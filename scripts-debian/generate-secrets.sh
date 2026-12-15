#!/usr/bin/env bash
# Sinh ngau nhien ADMIN_TOKEN va KHONO_SECRET_KEY, ghi vao file chi root doc duoc.
# Chay: sudo bash generate-secrets.sh [/etc/khono-secrets.env]
set -euo pipefail

ENV_FILE="${1:-/etc/khono-secrets.env}"

if ! command -v openssl >/dev/null 2>&1; then
  echo "Loi: can cai openssl (sudo apt install openssl)." >&2
  exit 1
fi

ADMIN_TOKEN="$(openssl rand -hex 32)"
KHONO_SECRET_KEY="$(openssl rand -base64 48)"

umask 077
cat > "${ENV_FILE}" <<EOF
# Sinh tu dong boi generate-secrets.sh — luu y giu co dinh KHONO_SECRET_KEY
ADMIN_TOKEN=${ADMIN_TOKEN}
KHONO_SECRET_KEY=${KHONO_SECRET_KEY}
EOF
chmod 600 "${ENV_FILE}"

echo "Da ghi: ${ENV_FILE} (quyen 600)."
echo ""
echo ">>> Them dong sau vao phan [Service] cua ca 2 file systemd:"
echo "    khono-dashboard.service va khono-approve.service"
echo ""
echo "  EnvironmentFile=${ENV_FILE}"
echo ""
echo ">>> Sau do:"
echo "  sudo systemctl daemon-reload"
echo "  sudo systemctl restart khono-dashboard.service khono-approve.service"
echo ""
echo "============================================================"
echo "ADMIN_TOKEN (dán vào giao diện Dashboard, mục Cấu hình API):"
echo "  ${ADMIN_TOKEN}"
echo "KHONO_SECRET_KEY (KHÔNG chia sẻ, giữ cố định):"
echo "  ${KHONO_SECRET_KEY}"
echo "============================================================"
