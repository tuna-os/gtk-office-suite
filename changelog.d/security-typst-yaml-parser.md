- **PDF export**: Typst's YAML loader now uses the maintained `yaml_serde` parser instead of the
  unmaintained `unsafe-libyaml` (RUSTSEC-2024-0449). The apps never load YAML through it (#1549).
