#!/usr/bin/env bash
# Run from the repository root with pdd-kit 0.0.14 on PATH.
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
[[ $(pdd-kit --version) == 'pdd-kit 0.0.14' ]] || { echo 'Expected pdd-kit 0.0.14' >&2; exit 1; }
# Both installers check the archive SHA-256 pins shipped with this kit.
pdd-kit tool verus install
pdd-kit tool lean install

tools=${PDD_KIT_TOOLS_HOME:-$HOME/.pdd-kit/tools}
export RUSTUP_TOOLCHAIN=1.100.0
export RUSTUP_HOME="$tools/rust/1.100.0/rustup"
export PATH="$tools/rust/1.100.0/bin:$PATH"
case $(uname -m) in
  x86_64) arch=x86 ;;
  aarch64) arch=arm64 ;;
  *) echo 'Use Linux x86_64 or aarch64.' >&2; exit 1 ;;
esac
bundle="$tools/verus/0.2026.11.29.f823b28/.verus/verus-$arch-linux"
# PRoot redirects hard links through /.l2s, breaking sibling lookup in Verus.
if [[ -d /.l2s ]]; then
  cp -R "$bundle" "$work/verus"
  bundle="$work/verus"
fi

python3 verification/extract.py > "$work/Hits.rs"
"$bundle/verus" --crate-type lib "$work/Hits.rs" | tee "$work/verdict"
grep -Fxq 'verification results:: 2 verified, 0 errors' "$work/verdict"

lean="${ELAN_HOME:-$HOME/.elan}/toolchains/leanprover--lean4---v4.37.0/bin/lean"
"$lean" -DwarningAsError=true --run verification/Score.lean > "$work/grid" || { cat "$work/grid" >&2; exit 1; }
# A shared Cargo target can contain an identically named build from a different checkout.
cargo build --locked --bin dotnet-crap --target-dir "$work/target"
python3 verification/replay.py "$work/target/debug/dotnet-crap" < "$work/grid"
