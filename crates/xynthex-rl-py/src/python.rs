//! The extension module `xynthex_rl_py._native` (feature `python`).

use std::path::PathBuf;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use crate::{
    ACTION_HEAD_COUNT, Config, EXECUTION1_ID, Environment, Error, EvalRole, LOCKSTEP1_ID,
    LOCKSTEP2_ID, OPTIONS1_ID, OPTIONS2_ID, Row, Step,
};

fn py_err(e: Error) -> PyErr {
    match e {
        Error::Config(_) | Error::Actions(_) => PyValueError::new_err(e.to_string()),
        Error::Pool(_) | Error::Outputs(_) | Error::Manifest(_) => {
            PyRuntimeError::new_err(e.to_string())
        }
    }
}

/// The environment of `env`, `scenario` and `feedback` (DES-MARL 2.1):
/// `lockstep` takes neither; `options` takes a library row (required) and an
/// optional linear impact term `(lambda, cap)` as decimal strings;
/// `execution` takes the parent order `(side, lots)` alone (ADR 0030).
fn environment(
    env: &str,
    scenario: Option<&str>,
    feedback: Option<(String, String)>,
    execution: Option<(String, u64)>,
) -> PyResult<Environment> {
    if execution.is_some() != (env == "execution") {
        return Err(PyValueError::new_err(
            "the execution environment, and only it, takes execution=(side, lots)",
        ));
    }
    match env {
        "execution" => {
            if scenario.is_some() || feedback.is_some() {
                return Err(PyValueError::new_err(
                    "the execution environment takes no scenario or feedback",
                ));
            }
            let (side, lots) = execution
                .ok_or_else(|| PyValueError::new_err("the execution environment needs an order"))?;
            let buy = match side.as_str() {
                "buy" => true,
                "sell" => false,
                other => {
                    return Err(PyValueError::new_err(format!(
                        "unknown side {other:?}: buy or sell"
                    )));
                }
            };
            Ok(Environment::Execution { buy, lots })
        }
        "lockstep" => {
            if scenario.is_some() || feedback.is_some() {
                return Err(PyValueError::new_err(
                    "the lockstep environment takes no scenario or feedback",
                ));
            }
            Ok(Environment::Lockstep)
        }
        "options" => {
            let name = scenario
                .ok_or_else(|| PyValueError::new_err("the options environment needs a scenario"))?;
            let row = Row::from_name(name)
                .ok_or_else(|| PyValueError::new_err(format!("unknown scenario {name:?}")))?;
            let feedback = match feedback {
                None => crate::Feedback::Exogenous,
                Some((lambda, cap)) => crate::linear_impact(&lambda, &cap).map_err(py_err)?,
            };
            Ok(Environment::Options { row, feedback })
        }
        other => Err(PyValueError::new_err(format!(
            "unknown environment {other:?}"
        ))),
    }
}

/// The role of `name` (the manifest's spelling, DES-REG).
fn role(name: &str) -> PyResult<EvalRole> {
    Ok(match name {
        "none" => EvalRole::None,
        "training" => EvalRole::Training,
        "baseline" => EvalRole::Baseline,
        "control" => EvalRole::Control,
        "trained" => EvalRole::Trained,
        "noise-floor" => EvalRole::NoiseFloor,
        other => return Err(PyValueError::new_err(format!("unknown role {other:?}"))),
    })
}

fn step_dict<'py>(py: Python<'py>, s: Step) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    let info = PyList::empty(py);
    for i in s.info {
        match i {
            None => info.append(py.None())?,
            Some(i) => {
                let e = PyDict::new(py);
                e.set_item("dropped", i.dropped)?;
                e.set_item("skipped_hedge", i.skipped_hedge)?;
                e.set_item("skipped_quote", i.skipped_quote)?;
                e.set_item("refused", i.refused)?;
                match i.options {
                    None => e.set_item("options", py.None())?,
                    Some(o) => {
                        let od = PyDict::new(py);
                        od.set_item("instrument", o.instrument)?;
                        od.set_item("empty_slot", o.empty_slot)?;
                        od.set_item("window_cancels", o.window_cancels)?;
                        od.set_item("commands", o.commands)?;
                        e.set_item("options", od)?;
                    }
                }
                match i.execution {
                    None => e.set_item("execution", py.None())?,
                    Some(x) => {
                        let xd = PyDict::new(py);
                        xd.set_item("executed", x.executed)?;
                        xd.set_item("working", x.working)?;
                        xd.set_item("remaining", x.remaining)?;
                        xd.set_item("skipped", x.skipped)?;
                        xd.set_item("commands", x.commands)?;
                        e.set_item("execution", xd)?;
                    }
                }
                info.append(e)?;
            }
        }
    }
    d.set_item("info", info)?;
    d.set_item("abort_code", s.abort_code)?;
    d.set_item("observations", s.observations)?;
    d.set_item("rewards", s.rewards)?;
    d.set_item("terminated", s.terminated)?;
    d.set_item("truncated", s.truncated)?;
    d.set_item("acting", s.acting)?;
    d.set_item("aborted", s.aborted)?;
    Ok(d)
}

/// A pool of the environment given (`lockstep`, the short R-M2 lockstep
/// variant, by default; `options` over a library row; or `execution` of a
/// parent order), of the role
/// given (`none` by default); `None` once closed.
#[pyclass(unsendable, module = "xynthex_rl_py._native")]
struct Pool(Option<crate::Pool>);

impl Pool {
    fn open(&self) -> PyResult<&crate::Pool> {
        self.0
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("the pool is closed"))
    }

    fn open_mut(&mut self) -> PyResult<&mut crate::Pool> {
        self.0
            .as_mut()
            .ok_or_else(|| PyRuntimeError::new_err("the pool is closed"))
    }
}

#[pymethods]
impl Pool {
    #[new]
    #[pyo3(signature = (agents, max_steps, num_envs, seed, run_dir=None, role="none", training_ref=None, next_step=true, env="lockstep", scenario=None, feedback=None, execution=None))]
    #[expect(
        clippy::too_many_arguments,
        reason = "the Python constructor's keywords"
    )]
    fn new(
        agents: usize,
        max_steps: u64,
        num_envs: u32,
        seed: u64,
        run_dir: Option<PathBuf>,
        role: &str,
        training_ref: Option<Vec<u8>>,
        next_step: bool,
        env: &str,
        scenario: Option<&str>,
        feedback: Option<(String, String)>,
        execution: Option<(String, u64)>,
    ) -> PyResult<Self> {
        let training_ref = training_ref
            .map(|h| {
                <[u8; 32]>::try_from(h)
                    .map_err(|_| PyValueError::new_err("training_ref is 32 bytes"))
            })
            .transpose()?;
        let cfg = Config {
            env: environment(env, scenario, feedback, execution)?,
            role: self::role(role)?,
            training_ref,
            next_step,
            ..Config::new(agents, max_steps, num_envs, seed, run_dir)
        };
        crate::Pool::new(&cfg)
            .map(|p| Self(Some(p)))
            .map_err(py_err)
    }

    /// The environment id (ADR 0016 16.1).
    #[getter]
    fn env_id(&self) -> PyResult<&'static str> {
        Ok(self.open()?.env_id())
    }

    /// The reward's rejection penalty, as a decimal string: what a
    /// training block records (DES-REG 12.1).
    #[getter]
    fn penalty(&self) -> PyResult<String> {
        Ok(self.open()?.penalty().to_string())
    }

    /// The reward's `f32` unit, as a decimal string: what a training block
    /// records (DES-REG 12.1).
    #[getter]
    fn f32_unit(&self) -> PyResult<String> {
        Ok(self.open()?.f32_unit().to_string())
    }

    /// Controlled agents per instance.
    #[getter]
    fn agents(&self) -> PyResult<usize> {
        Ok(self.open()?.agents())
    }

    /// Instances.
    #[getter]
    fn num_envs(&self) -> PyResult<usize> {
        Ok(self.open()?.num_envs())
    }

    /// The length of one agent's observation.
    #[getter]
    fn observation_len(&self) -> PyResult<usize> {
        Ok(self.open()?.observation_len())
    }

    /// The sizes of one agent's action heads.
    #[getter]
    fn action_nvec(&self) -> PyResult<Vec<usize>> {
        Ok(self.open()?.action_nvec().to_vec())
    }

    /// Whether the pool is closed.
    #[getter]
    fn closed(&self) -> bool {
        self.0.is_none()
    }

    /// Drops the pool: a running episode is sealed now, its queued
    /// refusals taped (ADR 0016 16.8). Later calls raise.
    fn close(&mut self) {
        self.0 = None;
    }

    /// Sets each controlled agent's policy hash (32 bytes each), in slot
    /// order.
    fn set_policy(&mut self, hashes: Vec<Vec<u8>>) -> PyResult<()> {
        let mut fixed = Vec::with_capacity(hashes.len());
        for h in hashes {
            let h: [u8; 32] = h
                .try_into()
                .map_err(|_| PyValueError::new_err("a policy hash is 32 bytes"))?;
            fixed.push(h);
        }
        self.open_mut()?.set_policy(&fixed).map_err(py_err)
    }

    /// Resets every instance, with one seed per instance or keeping the
    /// seeds; a dict of flat `[N, A, ..]` lists.
    #[pyo3(signature = (seeds=None))]
    fn reset_all<'py>(
        &mut self,
        py: Python<'py>,
        seeds: Option<Vec<u64>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let s = self
            .open_mut()?
            .reset_seeded(seeds.as_deref())
            .map_err(py_err)?;
        step_dict(py, s)
    }

    /// Steps every instance with `actions`, flat `[N, A, heads]`; a dict of
    /// flat `[N, A, ..]` lists.
    fn step<'py>(&mut self, py: Python<'py>, actions: Vec<i32>) -> PyResult<Bound<'py, PyDict>> {
        let s = self.open_mut()?.step(&actions).map_err(py_err)?;
        step_dict(py, s)
    }
}

/// The sealed record of a run directory: input and output hashes (hex) and
/// the refusals block as `(agent, ns)` pairs.
#[pyfunction]
fn sealed<'py>(py: Python<'py>, run_dir: PathBuf) -> PyResult<Bound<'py, PyDict>> {
    let s = crate::sealed(&run_dir).map_err(py_err)?;
    let d = PyDict::new(py);
    d.set_item("input_hash", s.input_hash)?;
    d.set_item("output_hash", s.output_hash)?;
    d.set_item("refusals", s.refusals)?;
    Ok(d)
}

/// The policy hash of `params` (ADR 0016 section 7): BLAKE3 of the domain
/// tag and each parameter as `f32` little endian, in the order given.
#[pyfunction]
fn policy_hash(params: Vec<f32>) -> Vec<u8> {
    xynthex_rl::policy_hash(&params).to_vec()
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Pool>()?;
    m.add_function(wrap_pyfunction!(sealed, m)?)?;
    m.add_function(wrap_pyfunction!(policy_hash, m)?)?;
    // The heads of the lockstep ids only: the options ids have their own,
    // `Pool.action_nvec`.
    m.add("ACTION_HEAD_COUNT", ACTION_HEAD_COUNT)?;
    m.add("LOCKSTEP1_ID", LOCKSTEP1_ID)?;
    m.add("LOCKSTEP2_ID", LOCKSTEP2_ID)?;
    m.add("OPTIONS1_ID", OPTIONS1_ID)?;
    m.add("OPTIONS2_ID", OPTIONS2_ID)?;
    m.add("EXECUTION1_ID", EXECUTION1_ID)?;
    m.add(
        "SCENARIOS",
        Row::ALL.iter().map(|r| r.name()).collect::<Vec<_>>(),
    )?;
    Ok(())
}
