#!/usr/bin/env bash
set -euo pipefail

# One-command installer/updater for Sophia Sandbox v2 on Armbian TV-Box (Debian 13 Trixie ARM64)
INSTALL_DIR="/opt/sophia-sandbox"
WORK_DIR="${INSTALL_DIR}/work"
VENV_DIR="${INSTALL_DIR}/venv"
SERVICE_FILE="/etc/systemd/system/sophia-sandbox.service"
TOKEN="${1:-}"

apt-get update -qq
apt-get install -y python3 python3-venv python3-pip

if ! id -u sophia >/dev/null 2>&1; then
  useradd --system --home-dir "${INSTALL_DIR}" --shell /bin/bash sophia
fi

mkdir -p "${WORK_DIR}"
cp -f "$(dirname "$0")/sophia_sandbox.py" "${INSTALL_DIR}/sophia_sandbox.py"
chmod +x "${INSTALL_DIR}/sophia_sandbox.py"

if [ ! -x "${VENV_DIR}/bin/pip" ]; then
  python3 -m venv "${VENV_DIR}"
fi
chown -R sophia:sophia "${INSTALL_DIR}"

cat > "${SERVICE_FILE}" <<EOF
[Unit]
Description=Sophia Armbian TV-Box Sandbox Daemon v2
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=sophia
WorkingDirectory=${WORK_DIR}
Environment=SANDBOX_HOST=0.0.0.0
Environment=SANDBOX_PORT=8790
Environment=SANDBOX_WORK_DIR=${WORK_DIR}
Environment=SANDBOX_VENV_DIR=${VENV_DIR}
Environment=SANDBOX_TOKEN=${TOKEN}
ExecStart=/usr/bin/python3 ${INSTALL_DIR}/sophia_sandbox.py
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now sophia-sandbox.service
systemctl restart sophia-sandbox.service
sleep 1
systemctl --no-pager status sophia-sandbox.service || true
echo ""
echo "Ready! Test: curl -s http://127.0.0.1:8790/health"
