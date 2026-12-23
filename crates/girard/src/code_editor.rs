//! The code editor used wherever Girard edits code or configuration: settings
//! forms, dialogs and the canvas. A syntax-highlighted [`EditorState`] that
//! remembers the text it was loaded with, so its owner can tell unsaved
//! edits, and that asks its owner to save on Ctrl/Cmd+S.

use std::path::Path;
use std::sync::{Arc, Once};

use gpui_kit::base::input::RopeExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::highlighter::{GrammarConfig, HighlightTheme, LanguageRegistry};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

gpui_kit::actions!(code_editor, [SaveFile]);

/// The key context of a focused code editor.
pub const CONTEXT: &str = "CodeEditor";
pub const SAVE_KEY: &str = "secondary-s";

/// Registers the languages gpui-component lacks and binds Save.
pub fn init(cx: &mut App) {
    register_languages();
    cx.bind_keys([crate::key_binding(cx, SAVE_KEY, SaveFile, Some(CONTEXT))]);
}

/// Dockerfiles, highlighted with their `RUN` bodies as shell, and Rattle.
fn register_languages() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let config = GrammarConfig::new(
            DOCKERFILE,
            tree_sitter::Language::new(tree_sitter_containerfile::LANGUAGE),
            vec!["bash".into()],
            tree_sitter_containerfile::HIGHLIGHTS_QUERY,
            tree_sitter_containerfile::INJECTIONS_QUERY,
            "",
        );
        let registry = LanguageRegistry::singleton();
        registry.register(DOCKERFILE, &config);
        registry.register("containerfile", &config);
        register_rattle(registry);
    });
}

pub const DOCKERFILE: &str = "dockerfile";
pub const RATTLE: &str = "rattle";

/// Rattle's own words, which Rust's grammar reads as identifiers (or, in
/// `requires { … }`, as the type of a struct literal): its contract
/// keywords and the words it reserves. `from` is a keyword only in a ghost
/// import, `ghost { from Lib.specs use spec }`, which Rust parses as a
/// struct literal or, with a longer path, as an error, so it's matched only
/// there and `T::from(x)` keeps its colors.
///
/// The highlighter keeps the first capture of a word, and Rust's pattern for
/// a call, `requires(x)`, comes before any pattern for a lone identifier, so
/// calls get a pattern of their own here.
const RATTLE_HIGHLIGHTS: &str = r#"
(call_expression
  function: (identifier) @keyword
  (#match? @keyword "^(ghost|requires|ensures|final|do|abstract|become|box|override|priv|try|typeof|unsized|virtual)$"))

([(identifier) (type_identifier)] @keyword
  (#match? @keyword "^(ghost|requires|ensures|final|do|abstract|become|box|override|priv|try|typeof|unsized|virtual)$"))

(struct_expression
  name: (type_identifier) @_ghost
  body: (field_initializer_list
    (shorthand_field_initializer (identifier) @keyword))
  (#eq? @_ghost "ghost")
  (#eq? @keyword "from"))

(ERROR (identifier) @keyword (#eq? @keyword "from"))
"#;

/// Rattle (`.rt`): Rust with contracts. It has no grammar of its own, so
/// it's parsed as Rust, with its contract keywords highlighted as keywords.
/// Macro bodies are injected as Rattle too, not Rust, so the keywords keep
/// their color inside `assert!(…)`.
///
/// Every `.rt` file is taken for Rattle: the other formats that use the
/// extension (RealText, for one) are rare and have no grammar here anyway.
fn register_rattle(registry: &LanguageRegistry) {
    let Some(rust) = registry.language("rust").filter(|c| c.has_grammar()) else {
        return;
    };
    let injections = rust.injections.replace(
        r#"injection.language "rust""#,
        &format!(r#"injection.language "{RATTLE}""#),
    );
    let injection_languages = rust
        .injection_languages
        .iter()
        .map(|name| {
            if name == "rust" {
                RATTLE.into()
            } else {
                name.clone()
            }
        })
        .collect();
    let config = GrammarConfig {
        name: RATTLE.into(),
        highlights: format!("{RATTLE_HIGHLIGHTS}\n{}", rust.highlights).into(),
        injections: injections.into(),
        injection_languages,
        ..rust
    };
    registry.register(RATTLE, &config);
    registry.register("rt", &config);
}

/// Whether `name` has a grammar.
fn has_grammar(name: &str) -> bool {
    LanguageRegistry::singleton()
        .language(name)
        .is_some_and(|config| config.name.as_ref() != "text")
}

/// The highlighter language for `path`: its extension, else its name
/// (`Makefile`, `Dockerfile`); `None` when there's no grammar for it.
pub fn language_for_path(path: impl AsRef<Path>) -> Option<String> {
    register_languages();
    let path = path.as_ref();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase);
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    // `Dockerfile.dev`, `Containerfile.base`.
    if name
        .as_deref()
        .is_some_and(|n| n.starts_with("dockerfile.") || n.starts_with("containerfile."))
    {
        return Some(DOCKERFILE.into());
    }
    // Formats highlighted with a related grammar.
    let alias = |name: String| match name.as_str() {
        "svg" | "xml" | "plist" => "html".to_string(),
        "jsonc" | "json5" => "json".to_string(),
        _ => name,
    };
    [extension, name]
        .into_iter()
        .flatten()
        .map(alias)
        .find(|name| has_grammar(name))
}

/// The theme's syntax colors, or the default ones for its appearance when
/// they were made for the other one (a theme without its own keeps the
/// light defaults).
pub fn highlight_theme(cx: &App) -> Arc<HighlightTheme> {
    let theme = cx.theme();
    if theme.highlight_theme.appearance.is_dark() == theme.is_dark() {
        theme.highlight_theme.clone()
    } else if theme.is_dark() {
        HighlightTheme::default_dark()
    } else {
        HighlightTheme::default_light()
    }
}

/// How tall an editor is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EditorHeight {
    /// The height of its container.
    #[default]
    Fill,
    /// About this many lines.
    Lines(usize),
    /// About this many lines at first, then growing or shrinking with its
    /// container, down to a few lines.
    Grow(usize),
}

/// The fewest lines a [`EditorHeight::Grow`] editor shrinks to.
const MIN_GROW_LINES: usize = 3;

/// How to set up a [`CodeEditor`].
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// A highlighter language, e.g. `"rust"`; plain text when `None`.
    pub language: Option<String>,
    pub soft_wrap: bool,
    pub placeholder: Option<SharedString>,
    pub height: EditorHeight,
    /// No border, fill or line numbers: text on the surface behind it, for
    /// writing rather than code.
    pub borderless: bool,
}

impl Options {
    pub fn language(language: impl Into<String>) -> Self {
        Self {
            language: Some(language.into()),
            ..Self::default()
        }
    }

    /// The language [`language_for_path`] picks for `path`.
    pub fn for_path(path: impl AsRef<Path>) -> Self {
        Self {
            language: language_for_path(path),
            ..Self::default()
        }
    }

    pub fn lines(mut self, lines: usize) -> Self {
        self.height = EditorHeight::Lines(lines);
        self
    }

    pub fn grow(mut self, lines: usize) -> Self {
        self.height = EditorHeight::Grow(lines);
        self
    }

    pub fn soft_wrap(mut self) -> Self {
        self.soft_wrap = true;
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn borderless(mut self) -> Self {
        self.borderless = true;
        self
    }
}

pub enum CodeEditorEvent {
    /// The user changed the text.
    Changed,
    /// The user asked to save (Ctrl/Cmd+S).
    Save,
}

pub struct CodeEditor {
    state: Entity<EditorState>,
    /// The text as last loaded or saved.
    original: String,
    height: EditorHeight,
    disabled: bool,
    borderless: bool,
    /// Takes pastes that carry files or pictures; see [`Self::set_paste_handler`].
    paste_handler: Option<PasteHandler>,
    _subscription: Subscription,
}

/// Takes a paste before the editor inserts its text; `true` consumes it.
type PasteHandler = std::rc::Rc<dyn Fn(&ClipboardItem, &mut Window, &mut App) -> bool>;

impl EventEmitter<CodeEditorEvent> for CodeEditor {}

impl CodeEditor {
    pub fn new(
        text: impl Into<String>,
        options: Options,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        register_languages();
        let text = text.into();
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .folding(false)
                .line_number(!options.borderless)
                .soft_wrap(options.soft_wrap)
                .default_value(text.clone());
            if let Some(language) = &options.language {
                state = state.language(language.clone());
            }
            if let Some(placeholder) = options.placeholder {
                state = state.placeholder(placeholder);
            }
            state
        });
        let subscription = cx.subscribe(&state, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.emit(CodeEditorEvent::Changed);
                cx.notify();
            }
        });
        Self {
            state,
            original: text,
            height: options.height,
            disabled: false,
            borderless: options.borderless,
            paste_handler: None,
            _subscription: subscription,
        }
    }

    /// Lets `handler` take pastes before the text goes in, such as files or
    /// pictures to attach; it returns `true` when it took one.
    pub fn set_paste_handler(
        &mut self,
        handler: impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) {
        self.paste_handler = Some(std::rc::Rc::new(handler));
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Replaces the text, which then counts as saved.
    pub fn set_text(
        &mut self,
        text: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        self.state
            .update(cx, |state, cx| state.set_value(text.clone(), window, cx));
        self.original = text;
        cx.notify();
    }

    /// Replaces the text as an edit the user can undo; it counts as unsaved.
    pub fn replace_text(
        &mut self,
        text: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        self.state
            .update(cx, |state, cx| state.replace_all(text, window, cx));
        cx.notify();
    }

    /// Types `text` at the cursor and focuses the editor.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = SharedString::from(text.to_string());
        self.state.update(cx, |state, cx| {
            state.insert(text, window, cx);
            state.focus(window, cx);
        });
        cx.emit(CodeEditorEvent::Changed);
        cx.notify();
    }

    /// Focuses the editor, keeping its cursor where it is.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Puts the cursor after the text and focuses the editor.
    pub fn move_to_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let end = state.text().offset_to_position(state.text().len());
            state.set_cursor_position(end, window, cx);
        });
    }

    /// Puts the cursor at the start of 1-based `line` and focuses the
    /// editor.
    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let position = gpui_kit::base::input::Position::new(line.saturating_sub(1), 0);
            state.set_cursor_position(position, window, cx);
        });
    }

    /// The text as last loaded or saved.
    pub fn original(&self) -> &str {
        &self.original
    }

    /// Whether the text differs from what was last loaded or saved.
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.state.read(cx).value().as_ref() != self.original
    }

    /// Counts the current text as saved.
    pub fn mark_saved(&mut self, cx: &mut Context<Self>) {
        self.original = self.text(cx);
        cx.notify();
    }
}

impl Render for CodeEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Rows plus the editor's own padding.
        let rows = |lines: usize| {
            cx.theme().mono_font_size * 1.5 * lines as f32 + crate::design::layout_px(16.)
        };
        let height = self.height;
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &SaveFile, _, cx| cx.emit(CodeEditorEvent::Save)))
            .w_full()
            .min_w_0()
            .map(|this| match height {
                EditorHeight::Fill => this.flex_1().size_full().min_h_0(),
                EditorHeight::Lines(lines) => this.h(rows(lines)),
                // Starts at its lines; a container with room to spare or too
                // little stretches or squeezes it.
                EditorHeight::Grow(lines) => this
                    .h(rows(lines))
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .min_h(rows(lines.min(MIN_GROW_LINES))),
            })
            .child(
                Editor::new(&self.state)
                    .disabled(self.disabled)
                    .appearance(!self.borderless)
                    .when_some(self.paste_handler.clone(), |editor, handler| {
                        editor.on_paste(move |item, window, cx| handler(item, window, cx))
                    })
                    .h(relative(1.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn picks_languages_for_paths() {
        assert_eq!(language_for_path("src/main.rs").as_deref(), Some("rs"));
        assert_eq!(language_for_path("Dockerfile").as_deref(), Some(DOCKERFILE));
        assert_eq!(
            language_for_path("deploy/Containerfile").as_deref(),
            Some("containerfile")
        );
        assert_eq!(
            language_for_path("app.dockerfile").as_deref(),
            Some(DOCKERFILE)
        );
        assert_eq!(
            language_for_path("Dockerfile.dev").as_deref(),
            Some(DOCKERFILE)
        );
        assert_eq!(language_for_path("icon.svg").as_deref(), Some("html"));
        assert_eq!(language_for_path("src/lib.rt").as_deref(), Some("rt"));
        assert_eq!(language_for_path("Makefile"), None, "make isn't enabled");
        assert_eq!(language_for_path("notes.unknownext"), None);
    }

    #[::core::prelude::v1::test]
    fn highlights_dockerfiles() {
        use gpui_kit::base::input::Rope;
        use gpui_kit::component::highlighter::SyntaxHighlighter;
        register_languages();
        let text = "FROM debian:bookworm\n# tools\nRUN apt-get update && echo \"hi\"\n";
        let mut highlighter = SyntaxHighlighter::new(DOCKERFILE);
        highlighter.update(None, &Rope::from_str(text), None);
        let theme = HighlightTheme::default_light();
        let styles = highlighter.styles(&(0..text.len()), &*theme);
        let styled = |needle: &str| {
            let at = text.find(needle).unwrap();
            styles.iter().any(|(range, style)| {
                range.start <= at && at < range.end && *style != HighlightStyle::default()
            })
        };
        assert!(styled("FROM"), "{styles:?}");
        assert!(styled("RUN"));
        assert!(styled("# tools"));
        assert!(styled("\"hi\""), "the shell is highlighted too");
    }

    #[::core::prelude::v1::test]
    fn highlights_rattle() {
        use gpui_kit::base::input::Rope;
        use gpui_kit::component::highlighter::SyntaxHighlighter;
        register_languages();
        let text = "ghost { from Lib.specs use spec };\n\
            ghost { from Rattle.syntax.specs.Internal.Keywords use entry_at, keyword_hash };\n\
            fn hash(word: &[u8]) -> usize\n\
            \x20   requires { word.len() > 0 }\n\
            \x20   ensures { result \u{2261} spec word }\n\
            {\n\
            \x20   let n = word.len(); // count\n\
            \x20   debug_assert!(requires(n) && final);\n\
            \x20   let k = Key::from(n);\n\
            \x20   n\n\
            }\n";
        let theme = HighlightTheme::default_light();
        for language in [RATTLE, "rt"] {
            let mut highlighter = SyntaxHighlighter::new(language);
            highlighter.update(None, &Rope::from_str(text), None);
            let styles = highlighter.styles(&(0..text.len()), &*theme);
            let style_at = |at: usize| {
                styles
                    .iter()
                    .find(|(range, _)| range.start <= at && at < range.end)
                    .map(|(_, style)| *style)
                    .unwrap_or_default()
            };
            let style = |needle: &str| style_at(text.find(needle).unwrap());
            let keyword = style("fn");
            assert_ne!(keyword, HighlightStyle::default(), "{styles:?}");
            assert_eq!(style("let"), keyword);
            for word in ["ghost", "requires", "ensures"] {
                assert_eq!(style(word), keyword, "{word} in {language}: {styles:?}");
            }
            assert_ne!(style("// count"), HighlightStyle::default());
            // A ghost import's `from`, with a short and a long path.
            for (at, _) in text.match_indices("{ from") {
                assert_eq!(style_at(at + 2), keyword, "from in {language}: {styles:?}");
            }
            // Inside a macro, injected as Rattle rather than Rust.
            // Rust would color `requires(n)` as a function call.
            let in_macro = text.find("assert!(").unwrap();
            for word in ["requires", "final"] {
                let at = in_macro + text[in_macro..].find(word).unwrap();
                assert_eq!(style_at(at), keyword, "{word} in a macro: {styles:?}");
            }
            // `from` elsewhere is a plain function name.
            assert_ne!(style_at(text.find("::from").unwrap() + 2), keyword);
        }
    }
}
