#!/bin/bash
# Usage: bash verification/dexter/setup.sh [--runtime-only] "$HOME/CMsparkModels/Dexter-1"
set -euo pipefail
umask 077
if [[ $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
    echo "Dexter requires macOS on Apple Silicon." >&2
    exit 2
fi
base=$(cd "$(dirname "$0")" && pwd)
runtime_only=0
if [[ ${1-} == --runtime-only ]]; then
    runtime_only=1
    shift
fi
test "$#" -eq 1 && [[ "$1" == /* ]] && test ! -e "$1" && test ! -L "$1" || {
    echo "Pass an absolute path for a new, private directory." >&2
    exit 2
}
mkdir -p "$(dirname "$1")"
mkdir "$1"
cd -P "$1"
test "$PWD" = "$1" || { echo "Use a canonical path without symlinks." >&2; exit 2; }
export UV_PROJECT_ENVIRONMENT="$PWD/.venv" UV_PYTHON_INSTALL_DIR="$PWD/python" UV_CACHE_DIR="$PWD/uv-cache"
export HF_HOME="$PWD/hf" HF_HUB_DISABLE_TELEMETRY=1 PYTHONDONTWRITEBYTECODE=1
source_id=$(sed -n 's/^SOURCE = "\([a-f0-9]*\)"$/\1/p' "$base/predict.py")
test "$(printf '%s' "$source_id" | wc -c)" -eq 40
git init -q upstream
git -C upstream remote add origin https://github.com/Steelman-Labs/dexter.git
git -C upstream fetch --depth 1 origin "$source_id"
git -C upstream checkout --quiet --detach FETCH_HEAD
test "$(git -C upstream rev-parse HEAD)" = "$source_id"
(cd upstream/server && uv sync --locked --no-dev --managed-python --python 3.13.18)
if [[ $runtime_only == 1 ]]; then
    echo "Pinned Dexter runtime ready. No model was downloaded."
    exit 0
fi
uv run --offline --no-project --python "$PWD/.venv/bin/python" python -B - "$base" <<'PY'
import sys
import subprocess
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from predict import REVISION, SHA256, verify

root = Path("checkpoint")
progress = "--progress-bar" if sys.stderr.isatty() else "--silent"
for index, name in enumerate(SHA256, 1):
    print(f"[{index}/{len(SHA256)}] Downloading {name}", flush=True)
    file = root / name
    file.parent.mkdir(parents=True, exist_ok=True)
    url = f"https://huggingface.co/SteelmanLabs/Dexter-1-0.8B/resolve/{REVISION}/{name}"
    subprocess.run(["curl", "--disable", "--proto", "=https", "--proto-redir", "=https",
                    "--fail", progress, "--show-error", "--location", "--retry", "3",
                    "--output", str(file), url], check=True)
print("Verifying SHA-256...", flush=True)
verify(root)
print("Verified pinned Dexter model files.")
PY
cp "$base/predict.py" ./predict.py
