#!/bin/sh
# The development SSH bastion: OpenSSH on Alpine, key login only, TCP forwarding on. Installed at
# start so the image stays a pinned stock one; the host key is made on the first start.
set -eu
apk add --no-cache openssh-server >/dev/null
adduser -D -s /bin/sh dblit 2>/dev/null || true
# A locked password would refuse key logins too; an unusable one does not.
echo 'dblit:*' | chpasswd -e
mkdir -p /home/dblit/.ssh
cp /keys/dev_ed25519.pub /home/dblit/.ssh/authorized_keys
chown -R dblit:dblit /home/dblit/.ssh
chmod 700 /home/dblit/.ssh
chmod 600 /home/dblit/.ssh/authorized_keys
ssh-keygen -A >/dev/null
cat > /etc/ssh/sshd_config <<'EOF'
PermitRootLogin no
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowUsers dblit
AllowTcpForwarding yes
PermitOpen postgres-private:5432
X11Forwarding no
PermitTTY no
EOF
exec /usr/sbin/sshd -D -e
