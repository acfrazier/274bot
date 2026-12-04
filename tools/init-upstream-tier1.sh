#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
fixture=crates/script-js/tests/upstream
module=$fixture/rs2b0t
pin=$(git rev-parse ":$module")
url=$(git config --no-includes -f .gitmodules --get "submodule.$module.url")

if [[ ! -e $module/.git ]]; then
    git submodule init -- "$module"
    git clone --no-checkout --filter=blob:none --depth=1 "$url" "$module"
fi
if ! git -C "$module" cat-file -e "$pin^{commit}" 2>/dev/null; then
    git -C "$module" fetch --filter=blob:none --depth=1 origin "$pin"
fi
python3 -c 'import json, sys; print(*("/test/" + row["file"] for row in json.load(sys.stdin)["files"]), sep="\n")' \
    < "$fixture/expected-2de6bb23.json" | git -C "$module" sparse-checkout set --no-cone --stdin
git -C "$module" checkout --detach "$pin"
