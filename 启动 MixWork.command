#!/bin/zsh
set -eu
cd "$(dirname "$0")"
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
export PORT="${PORT:-4321}"
url="http://127.0.0.1:$PORT"
mixwork_ready() {
  /usr/bin/curl --noproxy '*' -fsS --max-time 1 "$url/api/health" 2>/dev/null | /usr/bin/grep -Fq '"service":"mixwork","ready":true'
}
if mixwork_ready; then
  /usr/bin/open "$url"
  exit 0
fi
if ! command -v node >/dev/null || ! node -e 'require("node:sqlite");process.exit(parseInt(process.versions.node)<24?1:0)' >/dev/null 2>&1; then
  echo "MixWork 需要 Node.js 24 或更新版本。"
  exit 1
fi
echo "正在本机启动 MixWork。保持本窗口运行，按 Control-C 可停止。"
(
  for i in {1..60}; do
    if mixwork_ready; then
      /usr/bin/open "$url"
      exit 0
    fi
    sleep 0.15
  done
) &
exec node server.mjs
