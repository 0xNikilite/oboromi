use std::process::Stdio;

use qtbridge::QmlObject;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::oneshot;

pub struct SessionBackend {
    active: bool,
    running: bool,
    title_name: String,
    title_format: String,
    title_path: String,
    title_cover: String,
    timeout: i32,
    status: String,
    output: String,
    runtime: Runtime,
    cancel_tx: Option<oneshot::Sender<()>>,
}

impl Default for SessionBackend {
    fn default() -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to build tokio runtime");
        Self {
            active: false,
            running: false,
            title_name: String::new(),
            title_format: String::new(),
            title_path: String::new(),
            title_cover: String::new(),
            timeout: 60,
            status: String::new(),
            output: String::new(),
            runtime,
            cancel_tx: None,
        }
    }
}

#[qtbridge::qobject(Singleton)]
impl SessionBackend {
    qproperty!("active", Member = active, Notify = active_changed);
    qproperty!("running", Member = running, Notify = running_changed);
    qproperty!("titleName", Member = title_name, Notify = title_changed);
    qproperty!("titleCover", Member = title_cover, Notify = title_changed);
    qproperty!("status", Member = status, Notify = status_changed);
    qproperty!("output", Member = output, Notify = output_changed);

    #[qsignal(qml_name = "activeChanged")]
    fn active_changed(&mut self);

    #[qsignal(qml_name = "runningChanged")]
    fn running_changed(&mut self);

    #[qsignal(qml_name = "titleChanged")]
    fn title_changed(&mut self);

    #[qsignal(qml_name = "statusChanged")]
    fn status_changed(&mut self);

    #[qsignal(qml_name = "outputChanged")]
    fn output_changed(&mut self);

    #[qslot]
    fn launch(
        &mut self,
        name: String,
        format: String,
        path: String,
        cover: String,
        timeout: i32,
    ) {
        self.cancel_current();
        self.title_name = name;
        self.title_format = format;
        self.title_path = path;
        self.title_cover = cover;
        self.timeout = timeout.clamp(1, 3600);
        self.active = true;
        self.title_changed();
        self.active_changed();
        self.restart();
    }

    #[qslot]
    fn restart(&mut self) {
        self.cancel_current();
        self.output.clear();
        self.output_changed();
        self.status = "Running...".to_string();
        self.status_changed();
        self.running = true;
        self.running_changed();

        let Ok(exe) = std::env::current_exe() else {
            self.finish("Could not resolve oboromi executable path".to_string());
            return;
        };

        let format = self.title_format.clone();
        let path = self.title_path.clone();
        let timeout = self.timeout;
        let handle = self.get_thread_handle();
        let (tx, mut rx) = oneshot::channel::<()>();
        self.cancel_tx = Some(tx);

        self.runtime.spawn(async move {
            let mut cmd = Command::new(exe);
            cmd.arg("guest")
                .arg("--format")
                .arg(&format)
                .arg("--timeout")
                .arg(timeout.to_string());
            if !path.is_empty() {
                cmd.arg("--path").arg(&path);
            }
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    handle.invoke_mut(move |s| s.finish(format!("Failed to start guest: {err}")));
                    return;
                }
            };

            let mut stdout = child.stdout.take().map(|s| BufReader::new(s).lines());
            let mut stderr = child.stderr.take().map(|s| BufReader::new(s).lines());

            let mut stopped = false;
            loop {
                tokio::select! {
                    _ = &mut rx => {
                        stopped = true;
                        let _ = child.kill().await;
                        break;
                    }
                    line = async {
                        match stdout.as_mut() {
                            Some(reader) => reader.next_line().await,
                            None => std::future::pending().await,
                        }
                    }, if stdout.is_some() => {
                        match line {
                            Ok(Some(text)) => handle.invoke_mut(move |s| s.append_line(text)),
                            _ => stdout = None,
                        }
                    }
                    line = async {
                        match stderr.as_mut() {
                            Some(reader) => reader.next_line().await,
                            None => std::future::pending().await,
                        }
                    }, if stderr.is_some() => {
                        match line {
                            Ok(Some(text)) => handle.invoke_mut(move |s| s.append_line(text)),
                            _ => stderr = None,
                        }
                    }
                    else => break,
                }
            }

            let status_msg = match child.wait().await {
                Ok(exit) if stopped => {
                    let _ = exit;
                    "Stopped".to_string()
                }
                Ok(exit) if exit.success() => "Finished".to_string(),
                Ok(exit) => format!("Exited with status {exit}"),
                Err(err) => format!("Wait error: {err}"),
            };
            handle.invoke_mut(move |s| s.finish(status_msg));
        });
    }

    #[qslot]
    fn stop(&mut self) {
        self.cancel_current();
    }

    #[qslot]
    fn close(&mut self) {
        self.cancel_current();
        self.active = false;
        self.active_changed();
    }

    fn cancel_current(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
    }

    fn append_line(&mut self, line: String) {
        if !self.output.is_empty() {
            self.output.push('\n');
        }
        self.output.push_str(&line);
        self.output_changed();
    }

    fn finish(&mut self, status: String) {
        self.cancel_tx = None;
        self.running = false;
        self.running_changed();
        self.status = status;
        self.status_changed();
    }
}
