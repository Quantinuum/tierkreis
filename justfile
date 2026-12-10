set lists
set unstable

dev := "dev"
pytestargs := "--doctest-modules --cov=. --cov-report=html --cov-report=term"
uvrun(profile,args) := f"uv run --all-extras --config-settings-package tierkreis:build-args='--profile {{profile}}' {{args}}"

[private]
default:
  @just --list


[private]
uvrun profile +ARGS:
  uv run --all-extras --config-settings-package tierkreis:build-args='--profile {{profile}}' {{ARGS}}


[group('dev')]
setup profile=dev:
  uv sync --all-extras --config-settings-package tierkreis:build-args='--profile {{profile}}'


[group('ci')]
populate-cache profile=dev: (setup profile)
  cargo test --no-run


[group('build')]
[working-directory:'tierkreis/frontend']
build-frontend:
  pnpm i
  pnpm run build


[group('build')]
build-wheel: build-frontend
  maturin build --release --manifest-path tierkreis/Cargo.toml --out dist


# Run all linters and all tests.
[group('dev')]
check: typos lint test
  

# Run all test suites.
[group('test')]
test: rust-test python-test


[group('rust recipes')]
[group('test')]
rust-test: setup
  #!/usr/bin/env bash
  set -euo pipefail
  test_dir="$(mktemp -d "run.XXXXXX")"
  trap 'rm -rf "$test_dir"' EXIT
  DATABASE_URL="$test_dir/state.sqlite" cargo test

[group('rust recipes')]
[group('test')]
qdmi-test:
  bash tierkreis/tests/qdmi.sh test


[group('python recipes')]
[group('test')]
python-test: setup
  #!/usr/bin/env bash
  set -euo pipefail
  test_dir="$(mktemp -d "run.XXXXXX")"
  trap 'rm -rf "$test_dir"' EXIT
  DATABASE_URL="$test_dir/state.sqlite" just uvrun dev pytest tierkreis {{pytestargs}}


[group('python recipes')]
[group('test')]
workers-test: setup
  just uvrun dev pytest tierkreis_workers/pytket_worker {{pytestargs}}


# Lint all project files.
[group('lint')]
lint: rust-lint python-lint


[group('lint')]
typos:
  typos

[group('rust recipes')]
[group('lint')]
rust-lint:
  cargo fmt --check
  cargo clippy --features pyo3,inspect --all-targets --no-deps -- -D warnings

[group('rust recipes')]
[group('lint')]
qdmi-lint:
  bash tierkreis/tests/qdmi.sh lint


[group('python recipes')]
[group('lint')]
python-lint: setup
  just uvrun dev ruff check
  just uvrun dev ruff format --check
  just uvrun dev pyright .


# Apply all lint fixes where possible.
[group('fix')]
fix: rust-fix python-fix


[group('rust recipes')]
[group('fix')]
rust-fix:
  cargo fmt
  cargo clippy --features pyo3,inspect --all-targets --no-deps --fix


[group('python recipes')]
[group('fix')]
python-fix: setup
  just uvrun dev ruff check --fix
  just uvrun dev ruff format
  

[group('docs')]
docs profile=dev: (setup profile)
  @just docs/build {{profile}}


[group('dev')]
serve:
  just uvrun dev tkr serve --config tierkreis.toml


[group('dev')]
openapi:
  cargo run --manifest-path tierkreis/Cargo.toml --bin tkr -- openapi tierkreis/openapi.json


# Generate the python type stubs for the Rust pyo3 bindings.
#
# They need fixing to satisfy the lint checks.
[private]
[working-directory:'tierkreis']
tierkreis-py-stubs-gen:
  maturin generate-stubs --out . --features inspect


[private]
tierkreis-py-stubs: tierkreis-py-stubs-gen python-fix


[private]
stubs-generate dir:
  #!/usr/bin/env bash
  cd {{dir}}
  @uvrun dev main.py --stubs-path ./stubs.py
  {{ uvrun("dev", "main.py --stubs-path ./stubs.py") }}


workers := ["aer", "guppy", "ibmq", "nexus", "pytket", "quantinuum", "qulacs"]


[private]
worker-api-generate name:
  #!/usr/bin/env bash
  cd "tierkreis_workers/{{name}}_worker/tkr_{{name}}_worker_impl"
  {{ uvrun("dev", "main.py --stubs-path ../api/api.py") }}


[private]
workers-api-generate: *(worker-api-generate *workers) 


docs-workers := ["auth", "error", "hello_world", "multiple_outputs", "my_example", "qsci", "scipy", "substitution"]


[private]
docs-worker-api-generate name:
  #!/usr/bin/env bash
  cd "docs/source/examples/example_workers/{{name}}_worker/tkr_{{name}}_worker_impl"
  {{ uvrun("dev", "main.py --stubs-path ../api/api.py") }}


[private]
docs-workers-api-generate: *(docs-worker-api-generate *docs-workers) 


[group('dev')]
generate: setup tierkreis-py-stubs workers-api-generate docs-workers-api-generate
  @just stubs-generate 'tierkreis/tests/workers/graph'


# Check if there are any uncommitted changes in the working directory.
[private]
uncommitted:
  git update-index --refresh
  git diff-index --quiet HEAD --


# Check stubs for differences against source control after regenerating them.
[group('dev')]
generate-check: generate uncommitted


# Generate changelog entiries for a single sub-project from git history.
[private]
[group('changelog')]
[working-directory:'tierkreis']
tierkreis-changelog-generate *ARGS:
  git cliff -o CHANGELOG.md {{ARGS}}


[private]
[group('changelog')]
worker-changelog-generate name *ARGS:
  #!/usr/bin/env bash
  cd tierkreis_workers/{{name}}_worker
  git cliff -o CHANGELOG.md {{ARGS}}


[private]
[group('changelog')]
workers-changelog-generate *ARGS: *(worker-changelog-generate *workers ARGS) 


# Generate changelog entries for all sub-projects from git history.
[group('dev')]
[group('changelog')]
changelogs-generate *ARGS: (tierkreis-changelog-generate ARGS) (workers-changelog-generate ARGS)


# Bump the changelog entries based on git history.
[group('dev')]
[group('changelog')]
changelogs-bump: (changelogs-generate "--bump")


# Check that the CHANGELOG has been updated to the latest version.
[group('dev')]
[group('changelog')]
changelogs-check: changelogs-generate uncommitted
