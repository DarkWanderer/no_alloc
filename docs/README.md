# Documentation

- [architecture/](architecture/): how the checker is built and why
  - [design.md](architecture/design.md): packages, invocation, root discovery, reports
  - [traversal.md](architecture/traversal.md): the instance-graph walk and edge classification
  - [guarantees.md](architecture/guarantees.md): what a `Pass` proves, and the scope exclusions
- [reference/](reference/): command line, configuration and measured results
  - [usage.md](reference/usage.md): command line, configuration, report format, strict mode
  - [iterator-subset.md](reference/iterator-subset.md): which iterator patterns pass, measured
- [release/](release/): publishing
  - [releasing.md](release/releasing.md): publish order and pre-publish checks
