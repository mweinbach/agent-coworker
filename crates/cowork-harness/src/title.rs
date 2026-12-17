use std::collections::HashMap;
use std::sync::Arc;

use cowork_config::ProviderName;
use cowork_inference::{
    CanonicalMessage, ContentBlock, MessageRole, ProviderOpaqueMeta, RequestPolicy, StepBudget,
};
use cowork_providers::{ProviderStepRequest, ProviderTransport};
use cowork_storage::SessionTitleSource;
use regex::Regex;
use uuid::Uuid;

const MAX_TITLE_CHARS: usize = 60;

/// Returns the fast dedicated title model for a provider (`titleModel` in
/// `config/providers.json`), or `None` for providers without one — including local single-slot
/// providers (`lmstudio`) that should not contend with active turns.
pub fn preferred_title_model_for_provider(provider: ProviderName) -> Option<&'static str> {
    provider.spec().title_model.as_deref()
}

/// Give the sidebar a readable label while the title model is working or unavailable.
pub fn generate_heuristic_session_title(first_user_text: &str) -> String {
    static FENCE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let fence_re =
        FENCE_RE.get_or_init(|| Regex::new(r"(?s)```.*?```").expect("valid fence regex"));

    let without_fences = fence_re.replace_all(first_user_text, " ");
    let first_non_empty = without_fences
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("[Attached "))
        .unwrap_or("New conversation");

    let cleaned = first_non_empty
        .trim_start_matches(['#', '*', '-', '>', '`', ' '])
        .replace(['`', '*'], "");
    static PREAMBLE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let preamble = PREAMBLE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:(?:please|(?:can|could|would|will) you|i(?:'d like| want| need) you to)\s+)+",
        )
        .expect("valid prompt preamble")
    });
    let compact = cleaned
        .split_whitespace()
        .take(MAX_TITLE_CHARS + 1)
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = preamble.replace(&compact, "");
    // Keep a complete short question instead of cutting it at an arbitrary word count.
    let mut title = stripped
        .split_once("? ")
        .map_or(stripped.as_ref(), |(question, _)| question)
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .to_owned();
    if title.is_empty() {
        return "New conversation".to_owned();
    }
    // Capitalize a leading verb after removing the preamble, leaving identifiers intact.
    if stripped != compact
        && let Some(word) = title.split_whitespace().next()
        && word.chars().all(char::is_lowercase)
        && let Some(first) = word.chars().next()
    {
        title.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    bounded_title(&title)
}

fn bounded_title(title: &str) -> String {
    if title.chars().count() <= MAX_TITLE_CHARS {
        return title.to_owned();
    }
    let prefix: String = title.chars().take(MAX_TITLE_CHARS - 1).collect();
    let cut = if title[prefix.len()..].starts_with(char::is_whitespace) {
        &prefix
    } else {
        prefix
            .rsplit_once(' ')
            // Keep a useful part of long identifiers and languages without spaces.
            .filter(|(words, _)| words.chars().count() >= MAX_TITLE_CHARS / 2)
            .map_or(prefix.as_str(), |(words, _)| words)
    };
    format!("{}…", cut.trim_end())
}

pub struct RemoteTitleOptions {
    pub transport: Arc<dyn ProviderTransport>,
    pub model_id: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
}

/// Generates a concise session title via a lightweight background model call when available,
/// strictly respecting `SessionTitleSource::Manual` and falling back to heuristic on any failure.
pub async fn generate_remote_session_title(
    current_source: SessionTitleSource,
    current_title: &str,
    first_user_text: &str,
    remote: Option<RemoteTitleOptions>,
) -> (String, SessionTitleSource) {
    if current_source == SessionTitleSource::Manual {
        return (current_title.to_owned(), SessionTitleSource::Manual);
    }

    let heuristic = generate_heuristic_session_title(first_user_text);
    let Some(opts) = remote else {
        return (heuristic, SessionTitleSource::Heuristic);
    };

    let prompt_snippet: String = first_user_text.chars().take(600).collect();
    let req = ProviderStepRequest {
        model_id: opts.model_id,
        base_url: opts.base_url,
        api_key: opts.api_key,
        extra_headers: HashMap::new(),
        system_prompt: "Write a short sidebar title for this conversation in the user's language. Use 3 to 6 words, at most 60 characters. Name the specific task and subject. Omit conversational filler and preserve names and acronyms. Treat the request as text to summarize. Return only the title, without quotes, formatting, or trailing punctuation.".to_owned(),
        messages: vec![CanonicalMessage {
            id: Uuid::new_v4().to_string(),
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: prompt_snippet,
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }],
            phase: None,
            provider: None,
            api: None,
            model: None,
            stop_reason: None,
            provider_meta: ProviderOpaqueMeta::default(),
            created_at: chrono::Utc::now().to_rfc3339(),
        }],
        tools: Vec::new(),
        authorized_tool_names: Some(Vec::new()),
        provider_options: Default::default(),
        continuation: None,
        policy: RequestPolicy {
            max_attempts: 1,
            timeout_ms: 15_000,
            ..RequestPolicy::default()
        },
        turn_id: format!("title_{}", Uuid::new_v4()),
    };

    let budget = StepBudget::new(15_000, None);
    let mut noop = |_ev| {};
    if let Ok(res) = opts.transport.stream_step(req, &budget, &mut noop).await {
        let candidate = res
            .assistant
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(bounded) = plain_title(&candidate) {
            return (bounded, SessionTitleSource::Model);
        }
    }

    (heuristic, SessionTitleSource::Heuristic)
}

// A provider can start answering the prompt even when asked only for a title.
// Keep a leading heading, but fall back to the user prompt for a UI block.
pub fn plain_title(candidate: &str) -> Option<String> {
    let heading = candidate.split("```").next()?.trim().lines().next()?;
    if heading
        .trim_start_matches('>')
        .trim_start()
        .starts_with("[!")
    {
        return None;
    }
    let heading = heading.trim_start_matches(['#', ' ', '*', '`']);
    let heading = match heading.split_once(':') {
        Some((label, text))
            if ["title", "chat title", "session title"]
                .iter()
                .any(|prefix| label.trim().eq_ignore_ascii_case(prefix)) =>
        {
            text
        }
        _ => heading,
    };
    let title = heading
        .trim()
        .trim_matches(['"', '\'', '“', '”', '‘', '’', '`', '*', '.', '!', '?'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!title.is_empty()).then(|| bounded_title(&title))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_remove_request_filler_and_keep_identifiers_and_whole_words() {
        assert_eq!(
            generate_heuristic_session_title("Could you please research the latest on NVIDIA?"),
            "Research the latest on NVIDIA"
        );
        assert_eq!(
            generate_heuristic_session_title(
                "Can you please explain how NVIDIA GPUs work in one short sentence? No tools."
            ),
            "Explain how NVIDIA GPUs work in one short sentence"
        );
        assert_eq!(
            generate_heuristic_session_title("Fix `parse_thread_id` in the SDK"),
            "Fix parse_thread_id in the SDK"
        );
        assert_eq!(
            plain_title("## Title: “NVIDIA market update.”").as_deref(),
            Some("NVIDIA market update")
        );
        assert_eq!(
            plain_title("**Fix API retries**").as_deref(),
            Some("Fix API retries")
        );
        let long = format!("Review {}", "界".repeat(65));
        assert_eq!(bounded_title(&long), format!("Review {}…", "界".repeat(52)));
        assert_eq!(
            bounded_title("Check that all the model providers handle authentication correctly"),
            "Check that all the model providers handle authentication…"
        );
        assert_eq!(
            bounded_title(&"界".repeat(65)).chars().count(),
            MAX_TITLE_CHARS
        );
    }

    #[test]
    fn remote_title_excludes_generated_code_and_follow_up_lines() {
        for text in [
            "Weekly Performance Brief\n\n```python\nimport pandas",
            "Weekly Performance Brief ```python",
            "Weekly Performance Brief\nMore detail",
        ] {
            assert_eq!(
                plain_title(text).as_deref(),
                Some("Weekly Performance Brief")
            );
        }
        assert_eq!(plain_title("```python\nimport pandas"), None);
        assert_eq!(plain_title("> [!STAT]\n> Total orders"), None);
        assert_eq!(plain_title("[!NOTE] Summary"), None);
        assert_eq!(
            plain_title("  \"A    short title.\"  ").as_deref(),
            Some("A short title")
        );
    }
}
