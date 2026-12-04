//! One environment's virtual machine, run by QEMU on this server.
//!
//! Per environment there is a folder with its disk (a qcow2 overlay on the system image, so it
//! only holds what changed), the seed disk, QEMU's pid file and console log, and two sockets:
//! the runner's port (virtio-serial) and QEMU's machine protocol (QMP, for power-off).
//!
//! QEMU runs daemonized, so an environment keeps running while Agora restarts; at start-up
//! Agora finds the VMs that still run and connects to them again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// What a VM is doing, as people see it.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Stopped,
    /// with what is happening (downloading the image, booting, …)
    Starting(String),
    Running,
    Stopping,
    Failed(String),
}

impl Phase {
    pub fn name(&self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Starting(_) => "starting",
            Phase::Running => "running",
            Phase::Stopping => "stopping",
            Phase::Failed(_) => "failed",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Phase::Starting(s) | Phase::Failed(s) => Some(s),
            _ => None,
        }
    }
}

/// What a VM is started with.
#[derive(Debug, Clone)]
pub struct Spec {
    pub cpus: u32,
    pub memory_mib: u32,
    pub disk_gib: u32,
    /// the system image the disk is based on (only used when the disk is created)
    pub image: PathBuf,
    pub network: bool,
    pub hostname: String,
    /// ports of the server (on 127.0.0.1) that lead to ports in the VM
    pub forwards: Vec<(u16, u16)>,
}

/// The virtual graphics card a VM gets when the server shares its own.
const GPU_DEVICE: &str = "virtio-gpu-gl-pci";

/// The server's render node to share with VMs, if `AGORA_CLOUD_GPU` wants one and it can be done.
async fn gpu_node(cfg: &crate::config::Config, qemu: &str) -> Option<String> {
    let usable = |p: &std::path::Path| std::fs::OpenOptions::new().read(true).write(true).open(p).is_ok();
    let node = match cfg.cloud_gpu.trim() {
        "" | "none" | "off" => return None,
        "auto" => {
            let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri").ok()?.flatten().map(|e| e.path()).collect();
            nodes.sort();
            nodes.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD")) && usable(p))?
        }
        path => {
            let p = std::path::PathBuf::from(path);
            if !usable(&p) {
                tracing::warn!("AGORA_CLOUD_GPU: {path} can't be opened by the server's user (the render group); environments start without a graphics card");
                return None;
            }
            p
        }
    };
    // (QEMU's OpenGL parts are a package of their own on some systems)
    let help = async |flag: &str| {
        tokio::process::Command::new(qemu).args([flag, "help"]).output().await.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    };
    if !help("-device").await.contains(GPU_DEVICE) || !help("-display").await.contains("egl-headless") {
        if cfg.cloud_gpu.trim() != "auto" {
            tracing::warn!(
                "AGORA_CLOUD_GPU: this QEMU can't share a graphics card (no {GPU_DEVICE} or no egl-headless display); environments start without one"
            );
        }
        return None;
    }
    Some(node.to_string_lossy().into_owned())
}

/// How a script run in the VM ended.
#[derive(Debug)]
pub struct Exec {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub code: i32,
}

struct Link {
    tx: mpsc::UnboundedSender<String>,
}

pub struct Vm {
    pub id: Uuid,
    pub dir: PathBuf,
    phase: Mutex<Phase>,
    link: Mutex<Option<Link>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    /// the runner answered (`hello`)
    ready: watch::Sender<bool>,
    next: AtomicU64,
    /// starts and stops happen one at a time
    pub lifecycle: tokio::sync::Mutex<()>,
    /// the runner's version, as it said
    pub runner_version: Mutex<Option<String>>,
}

const RUNNER_SOCKET: &str = "r.sock";
const QMP_SOCKET: &str = "q.sock";
const PID_FILE: &str = "qemu.pid";
const CONSOLE: &str = "console.log";
/// The serial console's socket (a login prompt): what it prints also goes to [`CONSOLE`].
const TERMINAL_SOCKET: &str = "t.sock";
pub const DISK: &str = "disk.qcow2";
const SEED: &str = "seed.iso";

impl Vm {
    pub fn new(id: Uuid, dir: PathBuf) -> Arc<Vm> {
        Arc::new(Vm {
            id,
            dir,
            phase: Mutex::new(Phase::Stopped),
            link: Mutex::new(None),
            pending: Default::default(),
            ready: watch::Sender::new(false),
            next: AtomicU64::new(1),
            lifecycle: tokio::sync::Mutex::new(()),
            runner_version: Mutex::new(None),
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase.lock().expect("phase").clone()
    }

    pub fn set_phase(&self, p: Phase) {
        *self.phase.lock().expect("phase") = p;
    }

    pub fn is_ready(&self) -> bool {
        *self.ready.borrow()
    }

    fn name(&self) -> String {
        format!("agora-env-{}", self.id)
    }

    /// The QEMU process of this VM, when it runs.
    pub fn pid(&self) -> Option<u32> {
        let pid: u32 = std::fs::read_to_string(self.dir.join(PID_FILE)).ok()?.trim().parse().ok()?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        String::from_utf8_lossy(&cmdline).contains(&self.name()).then_some(pid)
    }

    /// Processors and memory (MiB) the running VM was started with (from QEMU's command line).
    pub fn running_size(&self) -> Option<(u32, u32)> {
        let pid = self.pid()?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let args: Vec<String> = cmdline.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok());
        Some((after("-smp")?, after("-m")?))
    }

    pub fn disk_exists(&self) -> bool {
        self.dir.join(DISK).exists()
    }

    /// Bytes the disk takes on the server.
    pub fn disk_bytes(&self) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(self.dir.join(DISK)).map(|m| m.blocks() * 512).unwrap_or(0)
    }

    /// The end of the VM's console output (for finding out why it doesn't start).
    pub fn console_tail(&self, max: usize) -> String {
        let bytes = std::fs::read(self.dir.join(CONSOLE)).unwrap_or_default();
        let from = bytes.len().saturating_sub(max);
        String::from_utf8_lossy(&bytes[from..]).replace('\r', "")
    }

    /// Starts the VM and waits until the runner in it answers. `step` is told what happens.
    pub async fn start(self: &Arc<Self>, cfg: &crate::config::Config, spec: &Spec, boot_timeout: Duration) -> Result<(), String> {
        if self.pid().is_some() {
            self.attach();
            return self.wait_ready(boot_timeout).await;
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("the environment's folder can't be made: {e}"))?;
        let sock = self.dir.join(RUNNER_SOCKET);
        if sock.as_os_str().len() > 100 {
            return Err(format!("the path {} is too long for a socket: set AGORA_CLOUD_DIR to a shorter folder", sock.display()));
        }
        if self.dir.to_string_lossy().contains(',') {
            return Err("the cloud folder's path must not contain a comma".into());
        }
        if !self.disk_exists() {
            self.set_phase(Phase::Starting("Creating the disk".into()));
            let format = image_format(cfg, &spec.image).await?;
            let image = spec.image.canonicalize().map_err(|e| format!("{}: {e}", spec.image.display()))?;
            let tmp = self.dir.join("disk.tmp");
            run(
                &cfg.qemu_img,
                &["create", "-q", "-f", "qcow2", "-b", &image.to_string_lossy(), "-F", &format, &tmp.to_string_lossy(), &format!("{}G", spec.disk_gib)],
            )
            .await?;
            std::fs::rename(&tmp, self.dir.join(DISK)).map_err(|e| e.to_string())?;
        } else {
            // a disk made smaller than the settings now want grows (its file system follows at boot)
            let disk = self.dir.join(DISK).to_string_lossy().to_string();
            let info: Value = serde_json::from_str(&run(&cfg.qemu_img, &["info", "--output=json", "-U", &disk]).await?).map_err(|e| e.to_string())?;
            let want = spec.disk_gib as u64 * 1024 * 1024 * 1024;
            if info["virtual-size"].as_u64().is_some_and(|have| have < want) {
                self.set_phase(Phase::Starting("Enlarging the disk".into()));
                run(&cfg.qemu_img, &["resize", "-q", &disk, &format!("{}G", spec.disk_gib)]).await?;
            }
        }
        self.set_phase(Phase::Starting("Starting the virtual machine".into()));
        let runner = runner_binary()?;
        let seed = self.dir.join(SEED);
        let (instance, hostname) = (self.id.to_string(), spec.hostname.clone());
        tokio::task::spawn_blocking(move || crate::cloud::seed::write(&seed, &instance, &hostname, &runner))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("the seed disk can't be written: {e}"))?;
        for f in [RUNNER_SOCKET, QMP_SOCKET, TERMINAL_SOCKET, PID_FILE] {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
        let qemu = cfg.qemu.clone().unwrap_or_else(|| format!("qemu-system-{}", std::env::consts::ARCH));
        let gpu = gpu_node(cfg, &qemu).await;
        let launch = async |gpu: Option<&str>| {
            tokio::process::Command::new(&qemu)
                .args(self.qemu_args(cfg, spec, gpu)?)
                .current_dir(&self.dir)
                .stdin(std::process::Stdio::null())
                .output()
                .await
                .map_err(|e| format!("{qemu} can't be started: {e} (is QEMU installed?)"))
        };
        let mut out = launch(gpu.as_deref()).await?;
        // a graphics card that can't be shared after all doesn't keep the environment from starting
        if !out.status.success() && gpu.is_some() {
            tracing::warn!(vm = %self.id, "QEMU didn't start with the graphics card, starting without: {}", String::from_utf8_lossy(&out.stderr).trim());
            for f in [RUNNER_SOCKET, QMP_SOCKET, TERMINAL_SOCKET, PID_FILE] {
                let _ = std::fs::remove_file(self.dir.join(f));
            }
            out = launch(None).await?;
        }
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.lines().filter(|l| !l.contains("falling back to tcg")).collect::<Vec<_>>().join("; ");
            let hint = if err.contains("KVM") || err.contains("kvm") {
                " The server's user needs access to /dev/kvm (the kvm group), or AGORA_CLOUD_ACCEL=kvm:tcg to fall back to (slow) emulation."
            } else {
                ""
            };
            return Err(format!("QEMU didn't start: {}.{hint}", err.trim()));
        }
        self.set_phase(Phase::Starting("Booting".into()));
        self.attach();
        self.wait_ready(boot_timeout).await?;
        if self.has_gpu() {
            // the environment's user (and its containers) may use the card without being in a group for it
            let open = "sudo -n sh -c 'chmod a+rw /dev/dri/renderD* /dev/dri/card* 2>/dev/null; true'";
            if let Err(e) = self.exec(open, &[], None, None, Duration::from_secs(20)).await {
                tracing::warn!(vm = %self.id, "the graphics card can't be opened to the environment's user: {e}");
            }
        }
        Ok(())
    }

    /// Whether the running VM was started with the server's graphics card (from QEMU's command line).
    pub fn has_gpu(&self) -> bool {
        self.pid().and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok()).is_some_and(|c| String::from_utf8_lossy(&c).contains(GPU_DEVICE))
    }

    /// `gpu`: the server's render node to share with the VM.
    fn qemu_args(&self, cfg: &crate::config::Config, spec: &Spec, gpu: Option<&str>) -> Result<Vec<String>, String> {
        let name = self.name();
        let mut a: Vec<String> = Vec::new();
        let mut push = |xs: &[&str]| a.extend(xs.iter().map(|s| s.to_string()));
        push(&["-name", &format!("{name},process={name}"), "-nodefaults", "-no-user-config"]);
        match gpu {
            // rendered on the server's card without a screen: OpenGL (virgl) and Vulkan (Venus) for the VM
            Some(node) => push(&["-display", &format!("egl-headless,rendernode={node}"), "-device", &format!("{GPU_DEVICE},venus=on,blob=on,hostmem=4G")]),
            None => push(&["-display", "none"]),
        }
        match std::env::consts::ARCH {
            "x86_64" => push(&["-machine", &format!("q35,accel={}", cfg.cloud_accel)]),
            "aarch64" => {
                let fw = cfg.cloud_firmware.as_ref().ok_or("set AGORA_CLOUD_FIRMWARE to the UEFI firmware (e.g. /usr/share/AAVMF/AAVMF_CODE.fd)")?;
                push(&["-machine", &format!("virt,accel={}", cfg.cloud_accel), "-bios", &fw.to_string_lossy()]);
            }
            other => return Err(format!("cloud environments don't run on {other} servers")),
        }
        let memory = spec.memory_mib.clamp(512, 262_144).to_string();
        push(&["-cpu", "max", "-smp", &spec.cpus.clamp(1, 64).to_string(), "-m", &memory]);
        if gpu.is_some() {
            // the card's buffers are shared with the server's renderer: the VM's memory has to be shareable
            push(&["-object", &format!("memory-backend-memfd,id=mem0,size={memory}M"), "-machine", "memory-backend=mem0"]);
        }
        push(&["-drive", &format!("file={DISK},if=virtio,format=qcow2,discard=unmap")]);
        push(&["-drive", &format!("file={SEED},if=virtio,format=raw,readonly=on")]);
        if spec.network {
            let fwd: String = spec.forwards.iter().map(|(host, guest)| format!(",hostfwd=tcp:127.0.0.1:{host}-:{guest}")).collect();
            push(&["-nic", &format!("user,id=net0,model=virtio-net-pci{fwd}")]);
        } else {
            push(&["-nic", "none"]);
        }
        push(&["-device", "virtio-rng-pci", "-device", "virtio-serial-pci"]);
        push(&["-chardev", &format!("socket,id=runner,path={RUNNER_SOCKET},server=on,wait=off")]);
        push(&["-device", &format!("virtserialport,chardev=runner,name={}", crate::cloud::runner::PORT_NAME)]);
        push(&["-qmp", &format!("unix:{QMP_SOCKET},server=on,wait=off")]);
        // the serial console: a terminal for people (one connection at a time), also logged
        push(&["-chardev", &format!("socket,id=con0,path={TERMINAL_SOCKET},server=on,wait=off,logfile={CONSOLE},logappend=on")]);
        push(&["-serial", "chardev:con0", "-pidfile", PID_FILE, "-daemonize"]);
        Ok(a)
    }

    /// Waits until the runner answers; gives up when the VM ends meanwhile (it was stopped, or
    /// it crashed) or after `timeout`.
    async fn wait_ready(&self, timeout: Duration) -> Result<(), String> {
        let mut rx = self.ready.subscribe();
        let until = tokio::time::Instant::now() + timeout;
        loop {
            if *rx.borrow_and_update() {
                self.set_phase(Phase::Running);
                return Ok(());
            }
            if self.pid().is_none() {
                return Err("the virtual machine ended while it was starting (see its console output)".into());
            }
            if tokio::time::Instant::now() >= until {
                return Err(format!("the environment didn't answer within {} seconds of booting (see its console output)", timeout.as_secs()));
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), rx.changed()).await;
        }
    }

    /// Keeps a connection to the runner while the VM runs (and notes when it has ended).
    pub fn attach(self: &Arc<Self>) {
        if self.link.lock().expect("link").is_some() {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.link.lock().expect("link") = Some(Link { tx });
        let vm = self.clone();
        tokio::spawn(async move {
            let mut buffered: Vec<String> = Vec::new();
            loop {
                if vm.pid().is_none() {
                    break;
                }
                let Ok(stream) = UnixStream::connect(vm.dir.join(RUNNER_SOCKET)).await else {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                // a runner that started before we connected said hello to nobody
                let _ = write.write_all(b"{\"op\":\"hello\"}\n").await;
                let mut alive = tokio::time::interval(Duration::from_secs(5));
                let ended = loop {
                    tokio::select! {
                        line = lines.next_line() => match line {
                            Ok(Some(l)) => vm.received(&l),
                            _ => break false,
                        },
                        msg = rx.recv() => match msg {
                            Some(m) => {
                                // what was sent before the runner said hello waits for it
                                if !vm.is_ready() { buffered.push(m); continue; }
                                if write.write_all(m.as_bytes()).await.is_err() { buffered.push(m); break false; }
                            }
                            None => break true,
                        },
                        _ = alive.tick() => {
                            if vm.pid().is_none() { break true; }
                            if vm.is_ready() {
                                for m in buffered.drain(..) {
                                    let _ = write.write_all(m.as_bytes()).await;
                                }
                            }
                        }
                    }
                };
                vm.ready.send_replace(false);
                if ended {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            vm.ready.send_replace(false);
            vm.pending.lock().expect("pending").clear();
            *vm.link.lock().expect("link") = None;
            if !matches!(vm.phase(), Phase::Failed(_)) {
                vm.set_phase(Phase::Stopped);
            }
        });
    }

    fn received(&self, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
        if msg["op"] == "hello" {
            *self.runner_version.lock().expect("version") = msg["version"].as_str().map(String::from);
            self.ready.send_replace(true);
            if matches!(self.phase(), Phase::Starting(_) | Phase::Stopped) {
                self.set_phase(Phase::Running);
            }
            return;
        }
        if let Some(id) = msg["id"].as_u64()
            && let Some(tx) = self.pending.lock().expect("pending").remove(&id)
        {
            let _ = tx.send(msg);
        }
    }

    /// Runs `sh -c script sh args…` in the VM as the environment's user, in `cwd`.
    pub async fn exec(&self, script: &str, args: &[&str], stdin: Option<&[u8]>, cwd: Option<&str>, timeout: Duration) -> Result<Exec, String> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({ "id": id, "op": "exec", "script": script, "args": args, "cwd": cwd, "timeoutSecs": timeout.as_secs().max(1) });
        if let Some(data) = stdin {
            msg["stdin"] = json!(b64.encode(data));
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending").insert(id, tx);
        let sent = {
            let link = self.link.lock().expect("link");
            link.as_ref().is_some_and(|l| l.tx.send(format!("{msg}\n")).is_ok())
        };
        if !sent || (!self.is_ready() && self.pid().is_none()) {
            self.pending.lock().expect("pending").remove(&id);
            return Err("The cloud environment isn't running.".into());
        }
        match tokio::time::timeout(timeout + Duration::from_secs(20), rx).await {
            Ok(Ok(r)) => Ok(Exec {
                stdout: r["stdout"].as_str().and_then(|s| b64.decode(s).ok()).unwrap_or_default(),
                stderr: r["stderr"].as_str().unwrap_or_default().to_string(),
                code: r["code"].as_i64().unwrap_or(-1) as i32,
            }),
            Ok(Err(_)) => Err("The cloud environment stopped while the command ran.".into()),
            Err(_) => {
                self.pending.lock().expect("pending").remove(&id);
                Err("The cloud environment didn't answer in time.".into())
            }
        }
    }

    /// Shuts the VM down: the system is asked first (ACPI), then QEMU is ended.
    pub async fn stop(&self, grace: Duration) -> Result<(), String> {
        if self.pid().is_none() {
            self.set_phase(Phase::Stopped);
            return Ok(());
        }
        self.set_phase(Phase::Stopping);
        let _ = self.qmp("system_powerdown").await;
        let until = tokio::time::Instant::now() + grace;
        while tokio::time::Instant::now() < until {
            if self.pid().is_none() {
                self.set_phase(Phase::Stopped);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let _ = self.qmp("quit").await;
        for _ in 0..20 {
            if self.pid().is_none() {
                self.set_phase(Phase::Stopped);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if let Some(pid) = self.pid() {
            let _ = run("kill", &["-KILL", &pid.to_string()]).await;
        }
        self.set_phase(Phase::Stopped);
        Ok(())
    }

    /// Sends one command to QEMU's machine protocol.
    async fn qmp(&self, command: &str) -> Result<(), String> {
        let stream = UnixStream::connect(self.dir.join(QMP_SOCKET)).await.map_err(|e| e.to_string())?;
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let step = Duration::from_secs(5);
        let _greeting = tokio::time::timeout(step, lines.next_line()).await.map_err(|_| "QMP timeout")?;
        write.write_all(b"{\"execute\":\"qmp_capabilities\"}\n").await.map_err(|e| e.to_string())?;
        let _ = tokio::time::timeout(step, lines.next_line()).await;
        write.write_all(format!("{{\"execute\":\"{command}\"}}\n").as_bytes()).await.map_err(|e| e.to_string())?;
        let _ = tokio::time::timeout(step, lines.next_line()).await;
        Ok(())
    }

    /// The serial console of the running VM (its login prompt), to type into and read from.
    /// QEMU takes one connection at a time.
    pub async fn terminal(&self) -> Result<UnixStream, String> {
        if self.pid().is_none() {
            return Err("the environment isn't running".into());
        }
        UnixStream::connect(self.dir.join(TERMINAL_SOCKET))
            .await
            .map_err(|_| "this environment was started before it had a terminal: restart it once".to_string())
    }

    /// Runs a command of QEMU's human monitor and answers what it printed.
    async fn hmp(&self, command: &str) -> Result<String, String> {
        let stream = UnixStream::connect(self.dir.join(QMP_SOCKET)).await.map_err(|e| e.to_string())?;
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let step = Duration::from_secs(5);
        let _greeting = tokio::time::timeout(step, lines.next_line()).await.map_err(|_| "QMP timeout")?;
        write.write_all(b"{\"execute\":\"qmp_capabilities\"}\n").await.map_err(|e| e.to_string())?;
        let _ = tokio::time::timeout(step, lines.next_line()).await;
        let cmd = json!({ "execute": "human-monitor-command", "arguments": { "command-line": command } });
        write.write_all(format!("{cmd}\n").as_bytes()).await.map_err(|e| e.to_string())?;
        // (events may come first)
        loop {
            let line = tokio::time::timeout(step, lines.next_line()).await.map_err(|_| "QMP timeout")?.map_err(|e| e.to_string())?.ok_or("QMP closed")?;
            let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if let Some(r) = v.get("return") {
                return Ok(r.as_str().unwrap_or_default().to_string());
            }
            if let Some(e) = v.get("error") {
                return Err(e["desc"].as_str().unwrap_or("QMP error").to_string());
            }
        }
    }

    /// The user-mode network's name (`net0`; VMs started before it was named have another).
    async fn user_net(&self) -> Result<String, String> {
        let info = self.hmp("info network").await?;
        info.lines()
            .find(|l| l.contains("type=user"))
            .and_then(|l| l.trim().trim_start_matches('\\').trim().split(':').next().map(str::to_string))
            .ok_or_else(|| "the VM has no network".to_string())
    }

    /// Forwards port `host` of the server (on 127.0.0.1) to `guest` in the running VM, in place
    /// of an earlier forward of that port.
    pub async fn hostfwd(&self, host: u16, guest: u16) -> Result<(), String> {
        let net = self.user_net().await?;
        let _ = self.hmp(&format!("hostfwd_remove {net} tcp:127.0.0.1:{host}")).await;
        let out = self.hmp(&format!("hostfwd_add {net} tcp:127.0.0.1:{host}-:{guest}")).await?;
        if out.trim().is_empty() { Ok(()) } else { Err(out.trim().to_string()) }
    }

    /// Takes a forward of the running VM off again.
    pub async fn hostfwd_remove(&self, host: u16) -> Result<(), String> {
        let net = self.user_net().await?;
        self.hmp(&format!("hostfwd_remove {net} tcp:127.0.0.1:{host}")).await.map(|_| ())
    }

    /// Removes the VM's disk and everything else of it (it must be stopped).
    pub fn remove_files(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The program put into VMs as their runner: this server's own binary.
fn runner_binary() -> Result<Vec<u8>, String> {
    // (for development and tests: another build of Agora)
    if let Some(p) = std::env::var_os("AGORA_RUNNER_BIN") {
        return std::fs::read(&p).map_err(|e| format!("AGORA_RUNNER_BIN: {e}"));
    }
    // /proc/self/exe stays readable when a deploy has replaced the file meanwhile
    std::fs::read("/proc/self/exe").or_else(|_| std::fs::read(std::env::current_exe()?)).map_err(|e| format!("the runner can't be read: {e}"))
}

async fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = tokio::process::Command::new(program).args(args).output().await.map_err(|e| format!("{program} can't be started: {e}"))?;
    if !out.status.success() {
        return Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// qcow2 or raw.
async fn image_format(cfg: &crate::config::Config, image: &Path) -> Result<String, String> {
    let info = run(&cfg.qemu_img, &["info", "--output=json", &image.to_string_lossy()]).await?;
    let v: Value = serde_json::from_str(&info).map_err(|e| e.to_string())?;
    match v["format"].as_str() {
        Some(f @ ("qcow2" | "raw")) => Ok(f.to_string()),
        Some(f) => Err(format!("the system image is {f}; give a qcow2 or raw cloud image")),
        None => Err("the system image's format isn't known".into()),
    }
}

/// Downloads the system image at `url` once (to `images/` in the cloud folder) and returns
/// its path. `progress` gets the share done (0–100).
pub async fn image(cfg: &crate::config::Config, url: &str, sha256: Option<&str>, progress: impl Fn(u8)) -> Result<PathBuf, String> {
    use futures::StreamExt;
    use sha2::Digest;
    let url = url.trim();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        let p = PathBuf::from(url);
        return if p.is_file() { Ok(p) } else { Err(format!("the system image {url} doesn't exist on the server")) };
    }
    let dir = cfg.cloud_dir.join("images");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = hex::encode(&sha2::Sha256::digest(url.as_bytes())[..12]);
    let path = dir.join(format!("{name}.img"));
    if path.is_file() {
        return Ok(path);
    }
    let resp = reqwest::Client::new().get(url).send().await.map_err(|e| format!("the system image can't be downloaded: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the system image can't be downloaded: {} answered {}", url, resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let tmp = dir.join(format!("{name}.part"));
    let mut file = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
    let mut hash = sha2::Sha256::new();
    let mut done = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("the download broke off: {e}"))?;
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        done += chunk.len() as u64;
        if let Some(pct) = (done * 100).checked_div(total) {
            progress(pct.min(100) as u8);
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    if let Some(want) = sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let got = hex::encode(hash.finalize());
        if !got.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("the system image's SHA-256 is {got}, not {want} as configured"));
        }
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}
