//! Celari App: desktop GUI entry point, `tracing_subscriber` logging,
//! panic recovery `.clr` snapshot hook, and headless `--smoke-test` check.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use celari_app::app::{CelariApp, RecoverySlot};
use celari_model::write_recovery_snapshot;
use celari_render::{CpuRenderer, StageRenderOptions};
use celari_timeline::evaluate_scene;

fn main() -> eframe::Result<()> {
    init_logging();

    let recovery_slot: RecoverySlot = Arc::new(Mutex::new(None));
    install_panic_recovery_hook(Arc::clone(&recovery_slot));

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--smoke-test") {
        run_headless_smoke_test();
        return Ok(());
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Celari Studio")
            .with_app_id("celari")
            .with_icon(Arc::new(celari_app::icons::app_icon_data()))
            .with_decorations(false)
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 620.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let slot_for_app = Arc::clone(&recovery_slot);
    eframe::run_native(
        "celari",
        native_options,
        Box::new(move |cc| Ok(Box::new(CelariApp::new(cc, Some(slot_for_app))))),
    )
}

fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .try_init();
}

fn recovery_directory() -> PathBuf {
    std::env::temp_dir().join("celari_recovery")
}

fn install_panic_recovery_hook(slot: RecoverySlot) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        if let Ok(guard) = slot.try_lock()
            && let Some((project, assets)) = guard.as_ref()
        {
            let dir = recovery_directory();
            match write_recovery_snapshot(&dir, &project.metadata.title, project, assets) {
                Ok(path) => {
                    eprintln!("Celari recovery snapshot written to {}", path.display());
                }
                Err(err) => {
                    eprintln!("Celari failed to write recovery snapshot: {err}");
                }
            }
        }
        prev_hook(panic_info);
    }));
}

fn run_headless_smoke_test() {
    let app = CelariApp::new_headless();
    let eval = evaluate_scene(&app.project, 0, 0).expect("scene 0 frame 0 evaluation");
    let mut cpu = CpuRenderer::new(320, 180).expect("CpuRenderer 320x180");
    let mut opts = StageRenderOptions::editor_default();
    opts.target_width = Some(320);
    opts.target_height = Some(180);
    let rgba = cpu
        .render_to_premul_rgba8(&eval, None, None, &opts)
        .expect("headless CPU render");
    assert_eq!(rgba.len(), 320 * 180 * 4);
    tracing::info!(
        "Celari headless smoke-test passed (format v{}, rendered {}x{})",
        celari_model::Project::CURRENT_FORMAT_VERSION,
        320,
        180
    );
}
