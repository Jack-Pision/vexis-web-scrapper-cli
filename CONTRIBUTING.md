# Contributing

This project is intentionally small and focused.

## Workflow

1. Create a branch.
2. Keep changes scoped to one concern.
3. Run the backend checks before opening a PR.
4. Prefer simple, direct implementations over additional abstraction.

## Local checks

```bash
cd backend
cargo test
cargo fmt --all --check
```
