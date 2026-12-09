# Third-party components

The MIT license applies to the first-party RiskKernel software and user documentation. Dependencies remain under their authors’ licenses. The source tree contains locked dependency references and uses Cargo and uv caches or upstream registries to obtain those dependencies. It carries no cached dependencies, vendored source trees or compiled executables.

Cargo can inspect locked dependency licenses with `cargo metadata --offline --locked --format-version 1` after caching the dependencies. The Python dependencies in `uv.lock` support the validation tools. Workbench execution uses the Python standard library. Third-party market inputs retain their source terms. The [manuscript PDF](docs/RiskKernel_Manuscript.pdf) identifies the empirical sources and is outside the repository’s MIT grant. Public redistribution terms for the manuscript and its empirical material have not been established. The bundled examples use synthetic inputs.
