//! The OpenRouter chat backend: the same [`Chat`] the local model implements, answered by a cloud model.

use std::sync::Mutex;

use anyhow::{Result, anyhow};
use engine::openrouter::{ApiError, Client};

use crate::refine::Chat;

/// Tokens and dollars spent by this process, for the `done` event.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spent {
    pub calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost: f64,
}

static SPENT: Mutex<Spent> = Mutex::new(Spent {
    calls: 0,
    prompt_tokens: 0,
    completion_tokens: 0,
    cost: 0.0,
});

/// What all remote calls of this process have cost so far.
pub fn spent() -> Spent {
    *SPENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct RemoteChat {
    client: Client,
    model: String,
}

impl RemoteChat {
    pub fn new(client: Client, model: &str) -> RemoteChat {
        RemoteChat {
            client,
            model: model.to_string(),
        }
    }
}

/// A token estimate that errs on the high side, so chunks never outgrow the model's context: about 3.5 characters
/// per token for ASCII text, and one token per character for other scripts (Chinese is close to that, Persian and
/// Russian are below it).
pub fn estimate_tokens(text: &str) -> usize {
    let (ascii, other) = text.chars().fold((0usize, 0usize), |(a, o), c| {
        if c.is_ascii() { (a + 1, o) } else { (a, o + 1) }
    });
    ascii.div_ceil(7) * 2 + other
}

impl Chat for RemoteChat {
    fn complete(&mut self, system: &str, user: &str, max_new_tokens: usize) -> Result<String> {
        match self
            .client
            .complete(&self.model, system, user, max_new_tokens)
        {
            Ok(reply) => {
                let mut s = SPENT
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                s.calls += 1;
                s.prompt_tokens += reply.prompt_tokens;
                s.completion_tokens += reply.completion_tokens;
                s.cost += reply.cost.unwrap_or(0.0);
                Ok(reply.text)
            }
            // `batch::FitContext` turns "does not fit" into a reply worth splitting, not a hard error
            Err(ApiError::TooLong) => Err(anyhow!(
                "the prompt does not fit the OpenRouter model's context"
            )),
            Err(e) => Err(anyhow!(e)),
        }
    }

    fn count_tokens(&self, text: &str) -> usize {
        estimate_tokens(text)
    }
}

#[cfg(test)]
mod tests {
    use super::estimate_tokens;

    #[test]
    fn the_estimate_is_on_the_high_side_for_every_script() {
        // real counts (cl100k / Qwen): about 1 token per 4 English characters
        assert!(estimate_tokens("Hello there, how are you doing today?") >= 37 / 4);
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("你好世界"), 4);
        assert!(estimate_tokens("سلام دنیا") >= 5);
    }
}
