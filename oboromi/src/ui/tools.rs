use std::panic::{AssertUnwindSafe, catch_unwind};

use qtbridge::QmlObject;
use serde_json::{Value, json};

fn line_color(line: &str) -> &'static str {
    if line.starts_with("Stopped:") || line.contains("FAIL") || line.starts_with("fatal:") {
        "#ff8b79"
    } else if line.starts_with("Guest returned")
        || line.starts_with("Guest exited")
        || line.contains("PASS")
    {
        "#8fe7ce"
    } else {
        "#ebebe8"
    }
}

fn to_model_lines(lines: &[String]) -> Vec<Value> {
    lines
        .iter()
        .map(|l| json!({ "text": l, "color": line_color(l) }))
        .collect()
}

pub struct ToolsBackend {
    running: bool,
    lines: Vec<Value>,
    plain_text: String,
}

impl Default for ToolsBackend {
    fn default() -> Self {
        Self {
            running: false,
            lines: Vec::new(),
            plain_text: String::new(),
        }
    }
}

#[qtbridge::qobject(Singleton)]
impl ToolsBackend {
    qproperty!("running", Member = running, Notify = running_changed);
    qproperty!("lines", Member = lines, Notify = lines_changed);
    qproperty!("plainText", Member = plain_text, Notify = lines_changed);

    #[qsignal(qml_name = "runningChanged")]
    fn running_changed(&mut self);

    #[qsignal(qml_name = "linesChanged")]
    fn lines_changed(&mut self);

    #[qslot(qml_name = "runCpuTests")]
    fn run_cpu_tests(&mut self) {
        self.start_run("Running CPU tests...", oboromi::tests::run::run_tests);
    }

    #[qslot(qml_name = "runGpuTests")]
    fn run_gpu_tests(&mut self) {
        self.start_run("Running GPU tests...", oboromi::tests::run_gpu_tests);
    }

    fn start_run(&mut self, banner: &str, runner: fn() -> Vec<String>) {
        if self.running {
            return;
        }
        self.running = true;
        self.running_changed();
        let initial = vec![banner.to_string(), "Running...".to_string()];
        self.plain_text = initial.join("\n");
        self.lines = to_model_lines(&initial);
        self.lines_changed();

        let handle = self.get_thread_handle();
        std::thread::spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(runner)) {
                Ok(lines) => lines,
                Err(payload) => {
                    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "unknown panic".to_string()
                    };
                    vec![format!("fatal: test runner panicked: {msg}")]
                }
            };
            handle.invoke_mut(move |tools| tools.finish_run(result));
        });
    }

    fn finish_run(&mut self, result: Vec<String>) {
        self.plain_text = result.join("\n");
        self.lines = to_model_lines(&result);
        self.lines_changed();
        self.running = false;
        self.running_changed();
    }
}
