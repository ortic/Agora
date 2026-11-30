//! The seed disk of an environment: cloud-init's configuration and the runner program. A stock
//! cloud image (Ubuntu, Debian) reads it at its first boot, creates the `agora` user and
//! installs the runner as a systemd service; at every later boot the service copies the runner
//! from the (newly written) seed again, so it is always the server's version.

use std::path::Path;

pub const USER: &str = "agora";
pub const HOME: &str = "/home/agora";
/// Where projects live in an environment: one folder each.
pub const PROJECTS: &str = "/home/agora/projects";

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
  - [udevadm, trigger, --subsystem-match=virtio-ports]
  - [udevadm, settle]
  - [systemctl, daemon-reload]
  - [systemctl, enable, --now, agora-runner.service]
"#,
        port = super::runner::PORT_NAME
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
