use super::*;
use crate::{CaptureResult, DisplayInfo, UiElement, WindowInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

/// Records what the runner asks for instead of touching the real desktop.
#[derive(Default)]
struct FakeDesktop {
    log: Mutex<Vec<String>>,
    windows: Mutex<Vec<WindowInfo>>,
    element: Option<UiElement>,
    escape: AtomicBool,
}

impl FakeDesktop {
    fn with_window(title: &str, process: &str) -> Self {
        Self { windows: Mutex::new(vec![win(1, title, process)]), ..Default::default() }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn record(&self, entry: String) -> Result<()> {
        self.log.lock().unwrap().push(entry);
        Ok(())
    }
}

fn win(handle: isize, title: &str, process: &str) -> WindowInfo {
    WindowInfo {
        handle,
        title: title.into(),
        process_name: process.into(),
        is_foreground: false,
    }
}

impl OsBackend for FakeDesktop {
    fn display_info(&self) -> Result<DisplayInfo> {
        Ok(DisplayInfo { width: 1000, height: 500 })
    }
    fn cursor_pos(&self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }
    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.windows.lock().unwrap().clone())
    }
    fn foreground_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.windows.lock().unwrap().first().cloned())
    }
    fn focus_window(&self, needle: &str) -> Result<WindowInfo> {
        let mut windows = self.windows.lock().unwrap();
        let idx = windows
            .iter()
            .position(|w| w.title.to_lowercase().contains(&needle.to_lowercase()))
            .ok_or_else(|| anyhow!("no window '{}'", needle))?;
        let found = windows.remove(idx);
        windows.insert(0, found.clone());
        Ok(found)
    }
    fn close_window(&self, needle: &str) -> Result<WindowInfo> {
        self.focus_window(needle)
    }
    fn launch_app(&self, command: &str, args: &[String]) -> Result<()> {
        self.record(format!("launch {} {}", command, args.join(" ")))
    }
    fn capture_jpeg(&self, _: u32, _: u8) -> Result<CaptureResult> {
        bail!("not used")
    }
    fn inspect_elements(&self, _: usize) -> Result<Vec<UiElement>> {
        Ok(self.element.clone().into_iter().collect())
    }
    fn element_at_point(&self, _: i32, _: i32) -> Result<Option<UiElement>> {
        Ok(None)
    }
    fn find_element(&self, _: &UiTarget) -> Result<Option<UiElement>> {
        Ok(self.element.clone())
    }
    fn read_window_text(&self, _: usize) -> Result<String> {
        Ok("screen text".into())
    }
    fn click(&self, x: i32, y: i32, button: &str, double: bool) -> Result<()> {
        self.record(format!("click {} {} {} {}", x, y, button, double))
    }
    fn type_text(&self, text: &str) -> Result<()> {
        self.record(format!("type {}", text))
    }
    fn press_chord(&self, chord: &str) -> Result<()> {
        self.record(format!("press {}", chord))
    }
    fn scroll(&self, _: i32, _: i32, dy: i32) -> Result<()> {
        self.record(format!("scroll {}", dy))
    }
    fn get_clipboard(&self) -> Result<String> {
        Ok("clip".into())
    }
    fn set_clipboard(&self, text: &str) -> Result<()> {
        self.record(format!("clipboard {}", text))
    }
    fn is_left_mouse_down(&self) -> bool {
        false
    }
    fn is_right_mouse_down(&self) -> bool {
        false
    }
    fn is_escape_down(&self) -> bool {
        self.escape.load(Ordering::Relaxed)
    }
    fn is_caps_lock_on(&self) -> bool {
        false
    }
    fn is_password_focused(&self) -> bool {
        false
    }
    fn pressed_vks(&self) -> Vec<u16> {
        Vec::new()
    }
}

/// Keeps tests away from the real `~/.sophtmaxdive`.
fn isolate_data_dir() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("sophtmaxdive-test-{}", std::process::id()));
        std::env::set_var("SOPHTMAXDIVE_DATA_DIR", dir);
    });
}

fn step(action: StepAction) -> SkillStep {
    SkillStep {
        id: "s".into(),
        title: "step".into(),
        action,
        wait_after: None,
        save_to: None,
        optional: false,
    }
}

fn typed(text: &str) -> SkillStep {
    step(StepAction::TypeText { text: text.into() })
}

fn click_named(name: &str) -> SkillStep {
    step(StepAction::Click {
        target: UiTarget { name: Some(name.into()), ..Default::default() },
        button: "left".into(),
        double_click: false,
    })
}

fn wait_for(title: &str, timeout_ms: u64) -> Option<WaitCondition> {
    Some(WaitCondition {
        window_title_contains: Some(title.into()),
        element_name: None,
        timeout_ms,
        settle_ms: 0,
    })
}

async fn run(desktop: &FakeDesktop, skill: &Skill, opts: RunOptions) -> SkillRunReport {
    isolate_data_dir();
    execute_skill(desktop, skill, &opts).await.unwrap()
}

#[tokio::test]
async fn dry_run_has_no_side_effects() {
    let desktop = FakeDesktop::default();
    let mut fetch = step(StepAction::FetchPageText {
        url: "http://127.0.0.1:1/unreachable".into(),
        max_chars: 10,
    });
    fetch.save_to = Some("dry_run_var".into());
    let llm = step(StepAction::LlmTransform { prompt: "{{dry_run_var}}".into(), system: None, model: None });
    let skill = Skill::new("t", "", vec![fetch, llm, typed("hi"), click_named("OK")]);
    let report = run(&desktop, &skill, RunOptions { dry_run: true, ..Default::default() }).await;
    assert!(report.ok, "{:?}", report.error);
    assert_eq!(report.steps.len(), 4);
    assert!(desktop.log().is_empty());
    assert!(WorkingMemory::load_default().get("dry_run_var").is_none());
}

#[tokio::test]
async fn a_risky_step_stops_the_run_before_anything_happens() {
    let desktop = FakeDesktop::default();
    let skill = Skill::new("t", "", vec![typed("hi"), click_named("Delete all")]);
    let report = run(&desktop, &skill, RunOptions::default()).await;
    assert!(!report.ok);
    assert_eq!(report.steps[0].tier, "safety-gate");
    assert!(desktop.log().is_empty());
}

#[tokio::test]
async fn the_element_actually_found_is_checked_too() {
    let desktop = FakeDesktop {
        element: Some(UiElement {
            id: "e1".into(),
            name: "Delete account".into(),
            control_type: "Button".into(),
            automation_id: "btn7".into(),
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        }),
        ..Default::default()
    };
    let by_id = step(StepAction::Click {
        target: UiTarget { automation_id: Some("btn7".into()), ..Default::default() },
        button: "left".into(),
        double_click: false,
    });
    let skill = Skill::new("t", "", vec![by_id]);
    assert!(!run(&desktop, &skill, RunOptions::default()).await.ok);
    assert!(desktop.log().is_empty());
    assert!(run(&desktop, &skill, RunOptions { allow_risky: true, ..Default::default() }).await.ok);
    assert_eq!(desktop.log(), ["click 5 5 left false"]);
}

#[tokio::test]
async fn a_window_that_never_appears_stops_the_run() {
    let desktop = FakeDesktop::with_window("Bank", "bank.exe");
    let mut launch = step(StepAction::LaunchApp { command: "winword".into(), args: vec![] });
    launch.wait_after = wait_for("Word", 100);
    let skill = Skill::new("t", "", vec![launch.clone(), typed("secret report")]);
    let report = run(&desktop, &skill, RunOptions::default()).await;
    assert!(!report.ok);
    assert_eq!(desktop.log(), ["launch winword "]);

    launch.optional = true;
    let skill = Skill::new("t", "", vec![launch, typed("x")]);
    assert!(run(&desktop, &skill, RunOptions::default()).await.ok);
}

#[tokio::test]
async fn launching_does_not_settle_for_the_old_window_right_away() {
    let desktop = FakeDesktop::with_window("Old - Notepad", "notepad.exe");
    let mut launch = step(StepAction::LaunchApp { command: "notepad".into(), args: vec![] });
    launch.wait_after = wait_for("Notepad", 2000);
    let skill = Skill::new("t", "", vec![launch]);

    let (report, _) = tokio::join!(run(&desktop, &skill, RunOptions::default()), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        desktop.windows.lock().unwrap().insert(0, win(2, "Untitled - Notepad", "notepad.exe"));
    });
    assert!(report.ok);
    let ms = report.total_elapsed_ms;
    assert!((200..900).contains(&ms), "waited {ms} ms");
}

#[tokio::test]
async fn escape_aborts_a_long_wait() {
    let desktop = FakeDesktop::default();
    let skill = Skill::new("t", "", vec![step(StepAction::Wait { ms: 60_000 }), typed("no")]);
    let (report, _) = tokio::join!(run(&desktop, &skill, RunOptions::default()), async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        desktop.escape.store(true, Ordering::Relaxed);
    });
    assert_eq!(report.error.as_deref(), Some(ABORTED));
    assert!(report.total_elapsed_ms < 5000);
    assert!(desktop.log().is_empty());
}

#[tokio::test]
async fn allowed_apps_limits_where_input_goes() {
    let desktop = FakeDesktop::with_window("Bank", "bank.exe");
    let mut skill = Skill::new("t", "", vec![typed("hi")]);
    skill.allowed_apps = vec!["notepad".into()];
    assert!(!run(&desktop, &skill, RunOptions::default()).await.ok);
    assert!(desktop.log().is_empty());
    skill.allowed_apps = vec!["bank".into()];
    assert!(run(&desktop, &skill, RunOptions::default()).await.ok);
}

#[tokio::test]
async fn only_step_outputs_are_persisted() {
    let desktop = FakeDesktop::default();
    let mut read = step(StepAction::GetClipboard);
    read.save_to = Some("persisted_out".into());
    let mut skill = Skill::new("t", "", vec![read, typed("{{run_only}} {{persisted_out}}")]);
    skill.defaults.insert("default_only".into(), "d".into());
    let vars = BTreeMap::from([("run_only".to_string(), "v".to_string())]);
    assert!(run(&desktop, &skill, RunOptions { vars, ..Default::default() }).await.ok);
    assert_eq!(desktop.log(), ["type v clip"]);
    let stored = WorkingMemory::load_default();
    assert_eq!(stored.get("persisted_out"), Some("clip"));
    assert!(stored.get("run_only").is_none());
    assert!(stored.get("default_only").is_none());
}

#[tokio::test]
async fn unsaved_outputs_are_returned_on_request() {
    let desktop = FakeDesktop::default();
    let skill = Skill::new("t", "", vec![step(StepAction::GetClipboard)]);
    assert!(run(&desktop, &skill, RunOptions::default()).await.outputs.is_empty());
    let opts = RunOptions { return_unsaved_outputs: true, ..Default::default() };
    assert_eq!(run(&desktop, &skill, opts).await.outputs["s"], "clip");
}

#[tokio::test]
async fn missing_recorded_passwords_are_reported_not_typed() {
    let desktop = FakeDesktop::default();
    let skill = Skill::new("t", "", vec![typed("{{secret_1}}")]);
    assert!(!run(&desktop, &skill, RunOptions::default()).await.ok);
    assert!(desktop.log().is_empty());
}

#[tokio::test]
async fn coordinates_scale_with_the_display() {
    let desktop = FakeDesktop::default();
    let click = step(StepAction::Click {
        target: UiTarget { rel_x: Some(0.5), rel_y: Some(0.5), x: Some(9), y: Some(9), ..Default::default() },
        button: "right".into(),
        double_click: true,
    });
    assert!(run(&desktop, &Skill::new("t", "", vec![click]), RunOptions::default()).await.ok);
    assert_eq!(desktop.log(), ["click 500 250 right true"]);
}
