#!/bin/sh
# Prepare users, credentials and the host key, then run sshd in the foreground.
set -eu

LAB_ROLE=${LAB_ROLE:?LAB_ROLE is required}
LAB_HOST_KEY=${LAB_HOST_KEY:?LAB_HOST_KEY is required}
LAB_SSHD_CONFIG=${LAB_SSHD_CONFIG:?LAB_SSHD_CONFIG is required}

mkdir -p /run/sshd /etc/ssh

# The host keys are generated on the host and mounted read-only. sshd refuses
# keys with loose permissions, so install a root-owned copy at startup.
cp "/lab/keys/$LAB_HOST_KEY" /etc/ssh/ssh_host_ed25519_key
chown root:root /etc/ssh/ssh_host_ed25519_key
chmod 600 /etc/ssh/ssh_host_ed25519_key

create_user() {
    name=$1
    password_name=$2
    eval "password=\${$password_name:-}"
    if [ -z "$password" ]; then
        echo "missing password for $name" >&2
        exit 1
    fi
    adduser -D -h "/home/$name" -s /bin/sh "$name" 2>/dev/null || true
    printf '%s:%s\n' "$name" "$password" | chpasswd
    mkdir -p "/home/$name/.ssh"
    cp /lab/keys/client_ed25519.pub "/home/$name/.ssh/authorized_keys"
    chown -R "$name:$name" "/home/$name/.ssh"
    chmod 700 "/home/$name/.ssh"
    chmod 600 "/home/$name/.ssh/authorized_keys"
}

case "$LAB_ROLE" in
    primary)
        create_user testuser LAB_PASSWORD_TESTUSER
        create_user sftpuser LAB_PASSWORD_SFTPUSER
        create_user restricteduser LAB_PASSWORD_RESTRICTEDUSER
        create_user noauthuser LAB_PASSWORD_NOAUTHUSER

        # Seed once: a container restart must not overwrite files created by tests.
        if [ ! -f /home/sftpuser/.lab-seeded ]; then
            cp -R /lab/data/sftp/. /home/sftpuser/
            # Deterministic large fixtures; kept out of git.
            tr '\000' 'L' < /dev/zero | head -c 1048576 > /home/sftpuser/large-1mb.bin
            tr '\000' 'B' < /dev/zero | head -c 8388608 > /home/sftpuser/large-8mb.bin
            chown -R sftpuser:sftpuser /home/sftpuser
            : > /home/sftpuser/.lab-seeded
            chown sftpuser:sftpuser /home/sftpuser/.lab-seeded
        fi

        # Root-owned paths used by permission-denied SFTP tests.
        mkdir -p /srv/readonly
        chown root:root /srv/readonly
        chmod 555 /srv/readonly
        printf 'lab secret - sftpuser must not read this\n' > /root/secret.txt
        chmod 600 /root/secret.txt
        ;;
    bastion)
        create_user jumpuser LAB_PASSWORD_JUMPUSER
        ;;
    internal)
        create_user internaluser LAB_PASSWORD_INTERNALUSER
        ;;
    *)
        echo "unknown LAB_ROLE: $LAB_ROLE" >&2
        exit 1
        ;;
esac

# OpenSSH on alpine has no UsePAM option; do not add it to the config files.
exec /usr/sbin/sshd -D -e -f "$LAB_SSHD_CONFIG"
