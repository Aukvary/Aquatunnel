#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cc -Wall -Wextra -Werror -fPIC -shared experiments/dsp/alloc-audit.c -ldl -o "$work/audit.so"
cat > "$work/runner" <<'RUNNER'
#!/usr/bin/env bash
set -euo pipefail
export AQUATUNNEL_ALLOC_AUDIT=1
export LD_PRELOAD="$(dirname "$0")/audit.so"
"$@" 2>&1 | tee /dev/stderr | grep -Fx 'callback allocation audit passed' > /dev/null
RUNNER
chmod +x "$work/runner"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$work/runner"
cargo test --locked --release --target x86_64-unknown-linux-gnu -p aquatunnel-daemon --test callback
