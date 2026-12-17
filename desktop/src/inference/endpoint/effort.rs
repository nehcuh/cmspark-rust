//! The model name alone does not identify a protocol or a gateway. Match
//! the approved route and exact model together, as in the side panel's
//! utils/reasoning-effort.ts contract. No probing or automatic retry.
use super::{Endpoint, Provider, Route};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}
use Effort::{High, Low, Max, Medium, Minimal, None as Off, XHigh};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Choice {
    effort: Effort,
    auxiliary: bool,
}

#[derive(Clone, Copy)]
enum Support {
    Unknown,
    Unsupported,
    Levels(&'static [Effort]),
    Adaptive(&'static [Effort]),
    Switch,
    AdaptiveSwitch,
    Qwen4,
}
use Support::*;

const THREE: &[Effort] = &[Low, Medium, High];
const FOUR: &[Effort] = &[Low, Medium, High, XHigh];
const FIVE: &[Effort] = &[Low, Medium, High, XHigh, Max];

impl Support {
    fn resolve(self, effort: Effort) -> Option<Effort> {
        // Old saved levels round up to the next available level and are
        // capped at the strongest one. For switches only 'none' turns off.
        let levels: &[Effort] = match self {
            Unknown | Unsupported => return None,
            Switch | AdaptiveSwitch => &[Off, High],
            Qwen4 => &[Off, Low, High, XHigh],
            Levels(levels) | Adaptive(levels) => levels,
        };
        levels
            .iter()
            .find(|level| **level >= effort)
            .or_else(|| levels.last())
            .copied()
    }
}

fn openai(model: &str) -> Support {
    match model {
        "gpt-5.4"
        | "gpt-5.4-2026-03-05"
        | "gpt-5.4-mini"
        | "gpt-5.4-mini-2026-03-17"
        | "gpt-5.2"
        | "gpt-5.2-2025-12-11"
        | "gpt-5.5" => Levels(&[Off, Low, Medium, High, XHigh]),
        "gpt-6.2-sol" | "gpt-6.2-astra" | "gpt-6.1-sol" | "gpt-6-astra" => Levels(FIVE),
        "gpt-6-sol" | "gpt-6-luna" | "gpt-6.1-terra" => {
            Levels(&[Off, Low, Medium, High, XHigh, Max])
        }
        "o3" | "o4-mini" => Levels(THREE),
        "gpt-5" | "gpt-5-mini" | "gpt-5-nano" => Levels(&[Minimal, Low, Medium, High]),
        "gpt-4.1" | "gpt-4.1-2025-04-14" | "gpt-4o" | "gpt-4o-2024-08-06" | "gpt-4o-2024-11-20" => {
            Unsupported
        }
        _ => Unknown,
    }
}

fn magpie(model: &str) -> Support {
    let Some(model) = model.strip_prefix("grok/") else {
        return Unknown;
    };
    let model = match model.split_once('@') {
        Some((name, suffix))
            if suffix
                .strip_suffix(['k', 'm'])
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
        {
            name
        }
        Some(_) => return Unknown,
        None => model,
    };
    match model.strip_suffix("-build-fast").unwrap_or(model) {
        "grok-4.5" => Levels(THREE),
        "grok-4.6" | "grok-4.7" => Levels(FOUR),
        _ => Unknown,
    }
}

impl Endpoint {
    fn support(&self, model: &str) -> Support {
        use Provider::{Anthropic, OpenAi, Responses};
        let remote = match &self.route {
            Route::Local(addr) if addr.port() == 3425 => return magpie(model),
            Route::Local(_) => return Unknown,
            Route::Remote(r) => r,
        };
        let host = remote
            .authority
            .strip_suffix(":443")
            .unwrap_or(&remote.authority)
            .to_ascii_lowercase();
        let path = remote.prefix.as_str();
        match (self.provider(), host.as_str(), path) {
            (OpenAi | Responses, "api.openai.com", "/v1") => openai(model),
            (Anthropic, "api.anthropic.com", "/v1") => match model {
                "claude-opus-5-5" | "claude-sonnet-5-5" | "claude-haiku-5-5"
                | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-5" | "claude-sonnet-5"
                | "claude-fable-5-2" | "claude-mythos-5-2" => Adaptive(FIVE),
                "claude-sonnet-4-6" | "claude-opus-4-6" => Adaptive(&[Low, Medium, High, Max]),
                "claude-opus-4-5" | "claude-opus-4-5-20251101" => Levels(THREE),
                "claude-sonnet-4-5" | "claude-haiku-4-5" => Unsupported,
                _ => Unknown,
            },
            (OpenAi, "api.deepseek.com", "/v1")
            | (Anthropic, "api.deepseek.com", "/anthropic/v1") => match model {
                "deepseek-flash"
                | "deepseek-v4-flash"
                | "deepseek-v4-flash-vision-exp"
                | "deepseek-v4-pro" => Levels(&[Off, Low, High, Max]),
                _ => Unknown,
            },
            (OpenAi, "api.moonshot.cn" | "api.moonshot.ai", "/v1") => match model {
                "kimi-k3" | "kimi-k3.1-pro" | "kimi-k3.1-pro-highspeed" => {
                    Levels(&[Low, High, Max])
                }
                "kimi-k2.6" | "kimi-k2.5" => Switch,
                _ => Unknown,
            },
            (OpenAi, "api.x.ai", "/v1") => match model {
                "grok-4.5" => Levels(THREE),
                "grok-4.6" | "grok-4.7" => Levels(FOUR),
                "grok-4.3" => Levels(&[Off, Low, Medium, High]),
                _ => Unknown,
            },
            (OpenAi, "open.bigmodel.cn" | "api.z.ai", "/api/paas/v4" | "/api/coding/paas/v4")
            | (Anthropic, "open.bigmodel.cn" | "api.z.ai", "/api/anthropic/v1") => match model {
                "glm-5.4" if path != "/api/paas/v4" => Levels(&[Low, High, Max]),
                _ if self.provider() == Anthropic => Unknown,
                "glm-5.3" | "glm-5.3-flash" | "glm-5.3-flashx" => Levels(&[Low, High, Max]),
                "glm-5.2" => Levels(&[Off, High, Max]),
                "glm-5.1" | "glm-5" | "glm-4.7" => Switch,
                _ => Unknown,
            },
            (OpenAi, "api.minimax.io" | "api.minimaxi.com", "/v1")
            | (Anthropic, "api.minimax.io" | "api.minimaxi.com", "/anthropic/v1") => match model {
                "MiniMax-M3.1-Flash" => Levels(FIVE),
                "MiniMax-M3" => AdaptiveSwitch,
                "MiniMax-M2.7" | "MiniMax-M2.7-highspeed" => Unsupported,
                _ => Unknown,
            },
            (OpenAi, host, "/compatible-mode/v1") | (Anthropic, host, "/apps/anthropic/v1")
                if model == "qwen4-max"
                    && matches!(
                        host,
                        "dashscope.aliyuncs.com"
                            | "dashscope-intl.aliyuncs.com"
                            | "dashscope-us.aliyuncs.com"
                            | "cn-hongkong.dashscope.aliyuncs.com"
                    ) =>
            {
                Qwen4
            }
            // Native Gemini uses a different protocol. The contract lists
            // these levels only for the OpenAI-compatible endpoint.
            (OpenAi, "generativelanguage.googleapis.com", "/v1beta/openai") => match model {
                "gemini-4-hydrogen" | "gemini-4-neon" => Levels(FOUR),
                "gemini-4-carbon"
                | "gemini-4-argon"
                | "gemini-3.8-flash"
                | "gemini-2.5-pro"
                | "gemini-2.5-flash"
                | "gemini-2.5-flash-lite"
                | "gemini-3.1-pro-preview" => Levels(THREE),
                "gemini-3.6-flash"
                | "gemini-3.5-flash-lite"
                | "gemini-3-flash-preview"
                | "gemini-3.1-flash-lite"
                | "gemini-3.1-flash-lite-preview" => Levels(&[Minimal, Low, Medium, High]),
                _ => Unknown,
            },
            _ => Unknown,
        }
    }

    pub(crate) fn with_effort(mut self, effort: Effort, auxiliary: bool) -> Self {
        let effort = if auxiliary && effort != Off {
            Low
        } else {
            effort
        };
        self.effort = Some(Choice { effort, auxiliary });
        self
    }

    pub(crate) fn with_translation_effort(
        mut self,
        model: &str,
        effort: Effort,
        image: bool,
    ) -> Self {
        // A translation may be built from an endpoint already configured
        // for a different task. Unknown models must not inherit its effort.
        self.effort = None;
        let support = self.support(model);
        let local_qwen = self.provider() == Provider::Local
            && model
                .to_ascii_lowercase()
                .strip_prefix("omlx/qwen4")
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('-'));
        if image && (local_qwen || support.resolve(Off) == Some(Off)) {
            return self.with_effort(Off, true);
        }
        match support {
            Unknown | Unsupported => self,
            _ => self.with_effort(effort, true),
        }
    }

    pub(crate) fn with_screenshot_translation(self, model: &str) -> Self {
        if self.provider() != Provider::Local {
            return self;
        }
        // Magpie groups can route to a reasoning-only model (e.g. Kimi
        // K3.1) that supports low but not none. Do not set a global override.
        if matches!(&self.route, Route::Local(addr) if addr.port() == 3425)
            && model
                .strip_prefix("group/")
                .is_some_and(|alias| !alias.trim().is_empty())
        {
            return self.with_effort(Low, true);
        }
        self.with_translation_effort(model, Off, true)
    }

    pub(crate) fn same_generation(&self, other: &Self) -> bool {
        self.same_connection(other) && self.effort == other.effort
    }

    fn resolved(&self, model: &str) -> Option<(Support, Effort)> {
        let choice = self.effort?;
        let support = self.support(model);
        let effort = match support {
            Unknown
                if choice.auxiliary
                    && matches!(self.provider(), Provider::Local | Provider::OpenAi) =>
            {
                choice.effort
            }
            _ => support.resolve(choice.effort)?,
        };
        Some((support, effort))
    }

    pub(crate) fn wire_effort(&self, model: &str) -> Option<Effort> {
        self.resolved(model).map(|(_, level)| level)
    }

    pub(in crate::inference) fn apply_effort(&self, model: &str, payload: &mut Value) {
        let Some((support, effort)) = self.resolved(model) else {
            return;
        };
        let fields = match (support, self.provider()) {
            (Switch | AdaptiveSwitch, _) => {
                let kind = if effort == Off {
                    "disabled"
                } else if matches!(support, AdaptiveSwitch) {
                    "adaptive"
                } else {
                    "enabled"
                };
                json!({"thinking":{"type":kind}})
            }
            (Qwen4, Provider::OpenAi) if effort == Off => json!({"enable_thinking":false}),
            (Qwen4, Provider::OpenAi) => json!({"enable_thinking":true,"reasoning_effort":effort}),
            (Adaptive(_), _) => {
                json!({"thinking":{"type":"adaptive"},"output_config":{"effort":effort}})
            }
            (_, Provider::Anthropic) if effort == Off => json!({"thinking":{"type":"disabled"}}),
            (_, Provider::Anthropic) => json!({"output_config":{"effort":effort}}),
            (_, Provider::Responses) => json!({"reasoning":{"effort":effort}}),
            _ => json!({"reasoning_effort":effort}),
        };
        if let (Some(body), Value::Object(fields)) = (payload.as_object_mut(), fields) {
            body.extend(fields);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Provider::{Anthropic, Gemini, OpenAi};

    #[test]
    fn screenshot_effort_is_scoped_to_the_selected_route_and_model() {
        // Inspect the actual wire fields without connecting to a live gateway.
        let magpie = Endpoint::local("http://127.0.0.1:3425/v1", "").unwrap();
        let other = Endpoint::local("http://127.0.0.1:8000/v1", "").unwrap();
        let remote =
            Endpoint::confirm_remote(OpenAi, "https://example.org:3425/v1", "fixture").unwrap();
        let alias = "group/fast";
        for (endpoint, model, expected) in [
            (&magpie, alias, json!({"reasoning_effort":"low"})),
            (&magpie, "grok/grok-4.7", json!({"reasoning_effort":"low"})),
            (&magpie, "group/", json!({})),
            (&magpie, "other/fast", json!({})),
            (&other, alias, json!({})),
            (&remote, alias, json!({})),
        ] {
            let selected = endpoint.clone().with_screenshot_translation(model);
            let mut body = json!({});
            selected.apply_effort(model, &mut body);
            assert_eq!(body, expected, "{model} on {}", endpoint.base());
        }
        assert_eq!(magpie.wire_effort(alias), None);
        assert_eq!(
            magpie
                .with_translation_effort(alias, Low, false)
                .wire_effort(alias),
            None
        );
    }

    #[test]
    fn native_effort_requires_the_expected_route_and_model() {
        for (protocol, base, model, level, expected) in [
            (
                OpenAi,
                "https://api.deepseek.com/v1",
                "deepseek-v4-pro",
                Medium,
                json!({"reasoning_effort":"high"}),
            ),
            (
                OpenAi,
                "https://api.deepseek.com.invalid/v1",
                "deepseek-v4-pro",
                Medium,
                json!({}),
            ),
            (
                OpenAi,
                "https://api.deepseek.com:444/v1",
                "deepseek-v4-pro",
                Medium,
                json!({}),
            ),
            (
                OpenAi,
                "https://api.z.ai/api/coding/paas/v4",
                "glm-5.4",
                XHigh,
                json!({"reasoning_effort":"max"}),
            ),
            (
                OpenAi,
                "https://api.z.ai/api/paas/v4",
                "glm-5.4",
                XHigh,
                json!({}),
            ),
            (
                OpenAi,
                "https://api.moonshot.cn/v1",
                "kimi-k2.6",
                Off,
                json!({"thinking":{"type":"disabled"}}),
            ),
            (
                Anthropic,
                "https://api.minimaxi.com/anthropic",
                "MiniMax-M3",
                High,
                json!({"thinking":{"type":"adaptive"}}),
            ),
            (
                OpenAi,
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "qwen4-max",
                Low,
                json!({"enable_thinking":true,"reasoning_effort":"low"}),
            ),
            (
                Gemini,
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini-2.5-pro",
                Low,
                json!({}),
            ),
            (
                OpenAi,
                "https://api.openai.com",
                "gpt-5.4-extra",
                High,
                json!({}),
            ),
        ] {
            let ep = Endpoint::confirm_remote(protocol, base, "fixture")
                .unwrap()
                .with_effort(level, false);
            let mut body = json!({});
            ep.apply_effort(model, &mut body);
            assert_eq!(body, expected, "{model} on {base}");
        }
    }

    #[test]
    fn translation_replaces_prior_preferences_and_revocation_covers_all_clones() {
        let endpoint =
            Endpoint::confirm_remote(OpenAi, "https://api.openai.com", "fixture").unwrap();
        let base = endpoint.clone().with_effort(High, false);
        let work = base.clone().with_effort(Low, true);
        assert!(work.same_connection(&base));
        assert!(!work.same_generation(&base));
        assert_eq!(work.wire_effort("gpt-4o"), None);
        assert_eq!(base.wire_effort("gpt-5"), Some(High));
        assert_eq!(
            base.clone()
                .with_translation_effort("gpt-5", Off, false)
                .wire_effort("gpt-5"),
            Some(Minimal)
        );
        assert_eq!(
            work.clone()
                .with_translation_effort("gpt-5.4", Low, true)
                .wire_effort("gpt-5.4"),
            Some(Off)
        );
        assert_eq!(
            work.clone()
                .with_translation_effort("gateway", Low, false)
                .wire_effort("gateway"),
            None
        );
        let magpie = Endpoint::local("http://127.0.0.1:3425/v1", "")
            .unwrap()
            .with_effort(Max, false);
        assert_eq!(
            magpie.wire_effort("grok/grok-4.7-build-fast@500k"),
            Some(XHigh)
        );
        assert_eq!(magpie.wire_effort("grok/grok-4.7@xk"), None);
        endpoint.revoke();
        assert!(!work.same_generation(&work.clone()));
    }
}
