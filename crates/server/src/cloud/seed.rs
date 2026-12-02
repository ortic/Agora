//! The seed disk of an environment: cloud-init's configuration and the runner program. A stock
//! cloud image (Ubuntu, Debian, Fedora, AlmaLinux, Rocky) reads it at its first boot, creates the `agora` user and
//! installs the runner as a systemd service; at every later boot the service copies the runner
//! from the (newly written) seed again, so it is always the server's version.
//!
//! At the first boot git is installed before the runner starts (the project's repository is
//! cloned right away), the rest of the usual development tools right after it
//! (`/usr/local/sbin/agora-setup`, logged to `/var/log/agora-setup.log`; `cloud-init status
//! --wait` waits for it).

use std::path::Path;

pub const USER: &str = "agora";
pub const HOME: &str = "/home/agora";
/// Where projects live in an environment: one folder each.
pub const PROJECTS: &str = "/home/agora/projects";

/// The first-boot setup: `git` installs git only, `all` the usual development tools. Any
/// package manager (apt, dnf, zypper); a package a release doesn't have is left out.
const SETUP: &str = r#"#!/bin/sh
# Agora: the development tools of a new cloud environment (run once by cloud-init)
export DEBIAN_FRONTEND=noninteractive
if [ "$1" = git ]; then
  APT="git ca-certificates"; RPM="git"
else
  APT="git ca-certificates curl wget openssh-client build-essential pkg-config make cmake python3 python3-pip python3-venv python-is-python3 nodejs npm ripgrep fd-find jq tree zip unzip xz-utils less vim-tiny procps lsof sqlite3 rsync libgl1-mesa-dri libegl1 libgles2 mesa-vulkan-drivers"
  RPM="git curl wget openssh-clients gcc gcc-c++ make cmake pkgconf python3 python3-pip nodejs npm ripgrep fd-find jq tree zip unzip xz less vim-minimal procps-ng lsof sqlite rsync tar mesa-dri-drivers mesa-libEGL mesa-vulkan-drivers"
fi
if command -v apt-get >/dev/null; then
  apt-get update -q
  # one by one is slow: try all at once, then each of them
  apt-get install -yq --no-install-recommends $APT || for p in $APT; do apt-get install -yq --no-install-recommends "$p"; done
elif command -v dnf >/dev/null; then
  if [ "$1" != git ] && grep -qiE '^ID="?(almalinux|rocky|rhel|centos)' /etc/os-release; then
    dnf -y install epel-release || true
    dnf config-manager --set-enabled crb 2>/dev/null || true
  fi
  dnf -y install --skip-unavailable $RPM 2>/dev/null || dnf -y install --setopt=strict=0 $RPM
elif command -v zypper >/dev/null; then
  zypper -n install $RPM
fi
if [ "$1" != git ] && command -v npm >/dev/null; then
  npm install -g --no-fund --no-audit yarn pnpm
fi
exit 0
"#;

fn user_data(hostname: &str) -> String {
    format!(
        r#"#cloud-config
hostname: {hostname}
users:
  - name: {USER}
    gecos: Agora
    shell: /bin/bash
    sudo: "ALL=(ALL) NOPASSWD:ALL"
    lock_passwd: true
ssh_pwauth: false
write_files:
  - path: /usr/local/sbin/agora-setup
    permissions: "0755"
    encoding: b64
    content: {setup}
  - path: /etc/udev/rules.d/90-agora-runner.rules
    permissions: "0644"
    content: |
      SUBSYSTEM=="virtio-ports", ATTR{{name}}=="{port}", OWNER="{USER}", MODE="0600"
  - path: /etc/systemd/system/agora-runner.service
    permissions: "0644"
    content: |
      [Unit]
      Description=Agora runner (the server's connection into this environment)
      After=local-fs.target
      [Service]
      ExecStartPre=+/bin/sh -c 'mkdir -p /run/agora-seed; mountpoint -q /run/agora-seed || mount -o ro LABEL=CIDATA /run/agora-seed; install -m 0755 /run/agora-seed/agora-runner /usr/local/bin/agora-runner; umount /run/agora-seed || true'
      ExecStartPre=+/bin/sh -c 'p=$$(readlink -f /dev/virtio-ports/{port}) && chown {USER} "$$p" && chmod 0600 "$$p"'
      ExecStart=/usr/local/bin/agora-runner runner --port /dev/virtio-ports/{port}
      User={USER}
      WorkingDirectory={HOME}
      Environment=HOME={HOME}
      Restart=always
      RestartSec=2
      StandardError=journal+console
      [Install]
      WantedBy=multi-user.target
  - path: {HOME}/.ssh/config
    owner: "{USER}:{USER}"
    permissions: "0600"
    defer: true
    content: |
      Host *
        StrictHostKeyChecking accept-new
runcmd:
  - [sh, -c, "mkdir -p {PROJECTS} && chown {USER}:{USER} {PROJECTS}"]
  - [sudo, -u, {USER}, -H, sh, -c, "test -f ~/.ssh/id_ed25519 || ssh-keygen -q -t ed25519 -N '' -C 'agora-{hostname}' -f ~/.ssh/id_ed25519"]
  - [sh, -c, "command -v git >/dev/null || /usr/local/sbin/agora-setup git >>/var/log/agora-setup.log 2>&1"]
  - [udevadm, trigger, --subsystem-match=virtio-ports]
  - [udevadm, settle]
  - [systemctl, daemon-reload]
  - [systemctl, enable, --now, agora-runner.service]
  - [sh, -c, "/usr/local/sbin/agora-setup all >>/var/log/agora-setup.log 2>&1"]
"#,
        port = super::runner::PORT_NAME,
        setup = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, SETUP),
    )
}

/// Writes the seed image for an environment to `path`. `instance` stays the same for the
/// environment's life (cloud-init runs its first-boot steps once per instance id).
pub fn write(path: &Path, instance: &str, hostname: &str, runner: &[u8]) -> std::io::Result<()> {
    let meta = format!("instance-id: {instance}\nlocal-hostname: {hostname}\n");
    let user = user_data(hostname);
    let tmp = path.with_extension("tmp");
    let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    super::iso::write(&mut f, "cidata", &[("meta-data", meta.as_bytes()), ("user-data", user.as_bytes()), ("agora-runner", runner)])?;
    std::io::Write::flush(&mut f)?;
    drop(f);
    std::fs::rename(tmp, path)
}
