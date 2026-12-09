//! The Ollama row in Settings › Providers, rendered headless in each state:
//! its models open with a download running and one failed and ollama.com's
//! library below, no models yet, and Ollama not running or not installed.

use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, HeadlessAppContext, ParentElement as _, px, size};
use providers::ollama::{
    LibraryModel, LibraryTag, LocalModel, ModelDetails, OllamaStatus, PullProgress,
};

use super::Workspace;
use crate::{
    assets::Assets,
    design,
    movable_dialog::MovableDialogExt as _,
    ollama_models::{Installed, OllamaModels, PullState},
    settings_dialog::{self, SettingsDialog},
};

fn installed(name: &str, size: u64, params: &str, caps: &[&str], ctx: u64) -> Installed {
    Installed {
        model: LocalModel {
            name: name.into(),
            size,
            digest: name.into(),
            modified_at: String::new(),
            family: name.split(':').next().unwrap_or_default().into(),
            parameter_size: params.into(),
            quantization: "Q4_K_M".into(),
        },
        details: ModelDetails {
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            context_length: Some(ctx),
        },
    }
}

fn library(name: &str, desc: &str, caps: &[&str], tags: &[(&str, u64)]) -> LibraryModel {
    LibraryModel {
        name: name.into(),
        description: desc.into(),
        capabilities: caps.iter().map(|c| c.to_string()).collect(),
        tags: tags
            .iter()
            .map(|(tag, size)| LibraryTag {
                tag: tag.to_string(),
                size: Some(*size),
            })
            .collect(),
    }
}

/// What each screenshot shows of Ollama.
fn seeded(state: &str) -> OllamaModels {
    let running = OllamaStatus::Running {
        version: "0.23.1".into(),
    };
    match state {
        "not-running" => {
            OllamaModels::preview(OllamaStatus::NotRunning { installed: true }, vec![])
        }
        "not-installed" => {
            OllamaModels::preview(OllamaStatus::NotRunning { installed: false }, vec![])
        }
        "empty" => OllamaModels::preview(running, vec![]),
        _ => {
            let mut m = OllamaModels::preview(
                running,
                vec![
                    installed(
                        "devstral:24b",
                        14_333_927_558,
                        "23.6B",
                        &["completion", "tools"],
                        131_072,
                    ),
                    installed(
                        "gemma3:12b",
                        8_149_190_253,
                        "12.2B",
                        &["completion", "vision"],
                        131_072,
                    ),
                    installed(
                        "gpt-oss:20b",
                        13_793_441_427,
                        "20.9B",
                        &["completion", "tools", "thinking"],
                        131_072,
                    ),
                    installed(
                        "qwen3-coder:30b",
                        18_556_700_222,
                        "30.5B",
                        &["completion", "tools"],
                        262_144,
                    ),
                ],
            );
            m.preview_pull(
                "qwen3:8b",
                PullState::Running,
                PullProgress {
                    status: "pulling a3de86cd1c13".into(),
                    total: 5_225_387_677,
                    completed: 1_933_393_440,
                },
            );
            m.preview_pull(
                "qwen3:14b",
                PullState::Failed("Not enough disk space.".into()),
                PullProgress::default(),
            );
            m.preview_search(
                "",
                vec![
                    library(
                        "qwen3-coder",
                        "Qwen's coding model for agentic work across large repositories.",
                        &["tools"],
                        &[("30b", 18_556_700_222)],
                    ),
                    library(
                        "gpt-oss",
                        "OpenAI's open-weight reasoning models, with adjustable reasoning effort.",
                        &["tools", "thinking"],
                        &[("20b", 13_793_441_427), ("120b", 65_369_819_443)],
                    ),
                    library(
                        "qwen3",
                        "Qwen's dense and mixture-of-experts models; the small ones suit quick tasks.",
                        &["tools", "thinking"],
                        &[("4b", 2_497_293_444), ("8b", 5_225_387_677), ("14b", 9_276_198_077)],
                    ),
                    library(
                        "devstral",
                        "Mistral's model for software-engineering agents that edit across files.",
                        &["tools"],
                        &[("24b", 14_333_927_558)],
                    ),
                ],
                false,
            );
            m
        }
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/local-models-ui-test"]
fn local_models_preview() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/local-models-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        for state in ["running", "not-running", "not-installed", "empty"] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
                Theme::change(mode, None, cx);
                // The section's state, in place of a real Ollama.
                let models = cx.new(|_| seeded(state));
                crate::hub::set(cx, models);
            });
            let mut workspace = None;
            let handle = cx
                .open_window(size(px(1240.), px(820.)), |window, cx| {
                    let view = cx.new(|cx| Workspace::new(window, cx));
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = workspace.unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let error = match state {
                        "not-running" => Some(
                            "Ollama isn't running at localhost:11434. Open the Ollama app, or run `ollama serve`.",
                        ),
                        "not-installed" => {
                            Some("Ollama isn't installed. Get it from ollama.com, then check again.")
                        }
                        _ => None,
                    };
                    w.hub.update(cx, |h, _| {
                        h.seed_providers_preview();
                        h.seed_ollama_preview(error, &["devstral:24b", "gpt-oss:20b", "qwen3-coder:30b"]);
                    });
                    let view =
                        cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx));
                    view.update(cx, |s, cx| s.preview_section(settings_dialog::PROVIDERS, cx));
                    let dialog = view.clone();
                    window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                        d.w(design::layout_px(settings_dialog::WIDTH))
                            .child(dialog.clone())
                    });
                })
            })
            .unwrap();
            for _ in 0..4 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("ollama-{state}-{appearance}.png")))
                .unwrap();
            // The models open under the row: scroll down to them.
            if state == "running" {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.scroll(
                        "delete-devstral:24b",
                        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
                        cx,
                    );
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("ollama-running-scrolled-{appearance}.png")))
                    .unwrap();
            }
        }
    }
}
