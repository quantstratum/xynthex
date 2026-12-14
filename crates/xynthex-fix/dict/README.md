# FIX dictionary provenance

`xynthex-fix44.xml` is derived from `OrchestraFIX44.xml` (FIX 4.4 EP311)
of FIX Trading Community, upstream commit
`cd24169a2abd8daba7c360987c7a46ca11873a12`, as embedded in
ironfix-dictionary 0.5.3.

Copyright (c) FIX Protocol Ltd. Licensed under the Apache License,
Version 2.0; see [LICENSE](LICENSE).

Changes: converted to QuickFIX XML form and extended with tags 20001 to
20020, the standard tag 969, the `ExecType (150)` value `L` and the
Xynthex specific messages (`src/dictionary.rs`).
