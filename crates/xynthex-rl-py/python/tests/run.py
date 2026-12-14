"""Runs every ``test_*`` function of the test modules given (no pytest in
the lock): ``python run.py test_pz test_gym``. Exits 1 on any failure, or when no test ran."""

import importlib
import pathlib
import sys
import traceback

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))


def main(names) -> int:
    failed = 0
    ran = 0
    for name in names:
        module = importlib.import_module(name)
        for attr in sorted(vars(module)):
            fn = getattr(module, attr)
            if attr.startswith("test_") and callable(fn):
                ran += 1
                try:
                    fn()
                    print(f"ok {name}.{attr}")
                except Exception:
                    failed += 1
                    print(f"FAILED {name}.{attr}")
                    traceback.print_exc()
    if ran == 0:
        print("FAILED: no test ran")
    return 1 if failed or ran == 0 else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
