//! The app's assets: its own brand icons on top of GPUI Kit's catalog.

use std::borrow::Cow;

use agent_core::HarnessKind;
use gpui_kit::assets::{AllAssets, IconName as Lucide, IconNamed};
use gpui_kit::component::Icon;
use gpui_kit::*;

macro_rules! brand_icons {
    ($($name:ident => $file:literal,)*) => {
        /// Logos of the agents and model vendors, from LobeHub's icon set (MIT).
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum BrandIcon {
            $($name,)*
        }

        impl BrandIcon {
            const ALL: &[Self] = &[$(Self::$name,)*];

            fn asset_path(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("brand/", $file),)*
                }
            }

            fn svg(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../assets/icons/", $file)),)*
                }
            }
        }
    };
}

brand_icons! {
    Claude => "claude.svg",
    Cohere => "cohere.svg",
    Copilot => "copilot.svg",
    DeepSeek => "deepseek.svg",
    Gemini => "gemini.svg",
    Gemma => "gemma.svg",
    Girard => "girard.svg",
    Grok => "grok.svg",
    Kimi => "kimi.svg",
    Meta => "meta.svg",
    Microsoft => "microsoft.svg",
    MiniMax => "minimax.svg",
    Mistral => "mistral.svg",
    Nova => "nova.svg",
    Nvidia => "nvidia.svg",
    OpenAi => "openai.svg",
    Perplexity => "perplexity.svg",
    Qwen => "qwen.svg",
    Zhipu => "zhipu.svg",
}

/// Substrings of a model id (or an OpenRouter-style `vendor/` prefix) and
/// whose logo they mean, most specific first.
const MODEL_BRANDS: &[(&str, BrandIcon)] = &[
    // Claude models are recognised by `agent_core::models::claude_family`.
    ("anthropic", BrandIcon::Claude),
    ("gemma", BrandIcon::Gemma),
    ("gemini", BrandIcon::Gemini),
    ("google", BrandIcon::Gemini),
    ("grok", BrandIcon::Grok),
    ("x-ai", BrandIcon::Grok),
    ("gpt", BrandIcon::OpenAi),
    ("codex", BrandIcon::OpenAi),
    ("openai", BrandIcon::OpenAi),
    ("mistral", BrandIcon::Mistral),
    ("mixtral", BrandIcon::Mistral),
    ("stral", BrandIcon::Mistral), // codestral, devstral, magistral, ministral
    ("deepseek", BrandIcon::DeepSeek),
    ("qwen", BrandIcon::Qwen),
    ("qwq", BrandIcon::Qwen),
    ("nemotron", BrandIcon::Nvidia),
    ("nvidia", BrandIcon::Nvidia),
    ("llama", BrandIcon::Meta),
    ("meta", BrandIcon::Meta),
    ("kimi", BrandIcon::Kimi),
    ("moonshot", BrandIcon::Kimi),
    ("glm", BrandIcon::Zhipu),
    ("zhipu", BrandIcon::Zhipu),
    ("z-ai", BrandIcon::Zhipu),
    ("minimax", BrandIcon::MiniMax),
    ("phi-", BrandIcon::Microsoft),
    ("microsoft", BrandIcon::Microsoft),
    ("command", BrandIcon::Cohere),
    ("cohere", BrandIcon::Cohere),
    ("nova", BrandIcon::Nova),
    ("amazon", BrandIcon::Nova),
    ("sonar", BrandIcon::Perplexity),
    ("perplexity", BrandIcon::Perplexity),
];

impl BrandIcon {
    /// The logo of the model's maker, guessed from its id.
    pub fn for_model(id: &str) -> Option<Self> {
        let id = id.to_lowercase();
        // OpenAI's reasoning models: o1, o3-mini, openai/o4-mini, …
        let name = id.rsplit('/').next().unwrap_or(&id);
        if name.starts_with('o') && name[1..].starts_with(|c: char| c.is_ascii_digit()) {
            return Some(Self::OpenAi);
        }
        if agent_core::models::claude_family(&id).is_some() {
            return Some(Self::Claude);
        }
        MODEL_BRANDS
            .iter()
            .find(|(needle, _)| id.contains(needle))
            .map(|&(_, brand)| brand)
    }
}

impl IconNamed for BrandIcon {
    fn path(self) -> SharedString {
        self.asset_path().into()
    }
}

/// The logo of the harness's maker.
pub fn harness_icon(kind: HarnessKind) -> Icon {
    Icon::new(match kind {
        HarnessKind::ClaudeCode => BrandIcon::Claude,
        HarnessKind::Codex => BrandIcon::OpenAi,
        HarnessKind::CopilotCli => BrandIcon::Copilot,
        HarnessKind::Girard => BrandIcon::Girard,
    })
}

/// The logo of the model's maker, or a generic chip.
pub fn model_icon(id: &str) -> Icon {
    match BrandIcon::for_model(id) {
        Some(brand) => Icon::new(brand),
        None => Icon::new(Lucide::Cpu),
    }
}

/// Girard's own logo, in full color.
pub const APP_ICON: &str = "app/icon.svg";
const APP_ICON_SVG: &[u8] = include_bytes!("../assets/app/icon.svg");

/// The logo as a rounded tile. Drawn as an image: icons are single-color.
pub fn app_logo(size: Pixels) -> Img {
    img(APP_ICON)
        .size(size)
        .flex_shrink_0()
        .rounded(size * 0.22)
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON {
            return Ok(Some(Cow::Borrowed(APP_ICON_SVG)));
        }
        match BrandIcon::ALL.iter().find(|i| i.asset_path() == path) {
            Some(icon) => Ok(Some(Cow::Borrowed(icon.svg()))),
            None => AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list = AllAssets.list(path)?;
        list.extend(
            BrandIcon::ALL
                .iter()
                .map(|i| i.asset_path())
                .chain([APP_ICON])
                .filter(|p| p.starts_with(path))
                .map(SharedString::from),
        );
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{APP_ICON, Assets, BrandIcon};
    use gpui_kit::AssetSource as _;
    use gpui_kit::assets::IconName;

    #[test]
    fn serves_brand_and_stock_icons() {
        for &icon in BrandIcon::ALL {
            let svg = Assets.load(icon.asset_path()).unwrap().unwrap();
            assert!(svg.starts_with(b"<svg"), "{icon:?}");
        }
        let logo = Assets.load(APP_ICON).unwrap().unwrap();
        assert!(logo.starts_with(b"<svg"));
        let stock = IconName::Cpu.path();
        assert!(Assets.load(&stock).unwrap().is_some());
    }

    #[test]
    fn recognizes_model_makers() {
        let cases = [
            ("claude-sonnet-4.5", Some(BrandIcon::Claude)),
            ("anthropic/claude-opus-4.1", Some(BrandIcon::Claude)),
            ("sonnet", Some(BrandIcon::Claude)),
            ("opusplan", Some(BrandIcon::Claude)),
            ("haiku", Some(BrandIcon::Claude)),
            ("gpt-5-mini", Some(BrandIcon::OpenAi)),
            ("openai/gpt-oss-120b", Some(BrandIcon::OpenAi)),
            ("o3-mini", Some(BrandIcon::OpenAi)),
            ("openai/o4-mini", Some(BrandIcon::OpenAi)),
            ("gemini-2.5-pro", Some(BrandIcon::Gemini)),
            ("google/gemma-3-27b-it", Some(BrandIcon::Gemma)),
            ("grok-code-fast-1", Some(BrandIcon::Grok)),
            ("mistralai/devstral-medium", Some(BrandIcon::Mistral)),
            ("codestral:latest", Some(BrandIcon::Mistral)),
            ("deepseek/deepseek-r1", Some(BrandIcon::DeepSeek)),
            ("qwen3-coder:30b", Some(BrandIcon::Qwen)),
            ("meta-llama/llama-4-maverick", Some(BrandIcon::Meta)),
            ("llama3.2", Some(BrandIcon::Meta)),
            ("moonshotai/kimi-k2", Some(BrandIcon::Kimi)),
            ("z-ai/glm-4.6", Some(BrandIcon::Zhipu)),
            ("minimax/minimax-m2", Some(BrandIcon::MiniMax)),
            ("phi-4", Some(BrandIcon::Microsoft)),
            ("cohere/command-r-plus", Some(BrandIcon::Cohere)),
            ("amazon/nova-pro-v1", Some(BrandIcon::Nova)),
            ("nvidia/llama-3.1-nemotron-70b", Some(BrandIcon::Nvidia)),
            ("perplexity/sonar-pro", Some(BrandIcon::Perplexity)),
            ("oswe-vscode-prime", None),
        ];
        for (id, brand) in cases {
            assert_eq!(BrandIcon::for_model(id), brand, "{id}");
        }
    }
}
