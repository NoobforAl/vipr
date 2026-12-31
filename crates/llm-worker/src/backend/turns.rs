//! Turn formats written out here, for models llama.cpp gets wrong: it doesn't run a model's Jinja chat template, it
//! guesses which of its built-in formats the template is. Each one below is what the model's own template writes.

/// A format that replaces llama.cpp's guess, recognised by the chat template inside the GGUF file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFormat {
    /// Hy-MT3 1.8B. llama.cpp takes it for Hunyuan-VL, which puts the user's text before its marker.
    HyMtSmall,
    /// Hy-MT3 7B. llama.cpp takes it for Hunyuan MoE, which starts the text a second time after a system message.
    HyMt,
    /// ChatML with a thinking mode (Qwen3.5). It thinks unless the answer starts with an empty think block, which
    /// llama.cpp's ChatML doesn't write.
    NoThinkChatMl,
}

impl TurnFormat {
    /// The format for a model with this chat template; `None` leaves it to llama.cpp.
    pub fn detect(template: &str) -> Option<TurnFormat> {
        let has = |part: &str| template.contains(part);
        if has("<｜hy_User｜>{{ message['content'] }}") {
            Some(TurnFormat::HyMtSmall)
        } else if has("ns.has_head") && has("<|extra_0|>") && has("<|extra_4|>") {
            Some(TurnFormat::HyMt)
        } else if has("<|im_start|>") && has("enable_thinking") {
            Some(TurnFormat::NoThinkChatMl)
        } else {
            None
        }
    }

    /// One user turn, after `system` if there is any, up to where the model's answer starts. It includes the text
    /// start marker where the template has one; the Hy-MT3 files don't ask the tokenizer to add it.
    pub fn prompt(self, system: &str, user: &str) -> String {
        match self {
            TurnFormat::HyMtSmall => {
                let head = if system.is_empty() {
                    String::new()
                } else {
                    format!("{system}<｜hy_place▁holder▁no▁3｜>")
                };
                format!("<｜hy_begin▁of▁sentence｜>{head}<｜hy_User｜>{user}<｜hy_Assistant｜>")
            }
            TurnFormat::HyMt => {
                let head = if system.is_empty() {
                    String::new()
                } else {
                    format!("{system}<|extra_4|>")
                };
                format!("<|startoftext|>{head}{user}<|extra_0|>")
            }
            TurnFormat::NoThinkChatMl => {
                let head = if system.is_empty() {
                    String::new()
                } else {
                    format!("<|im_start|>system\n{}<|im_end|>\n", system.trim())
                };
                format!(
                    "{head}<|im_start|>user\n{}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n",
                    user.trim()
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The parts of the real templates (tencent/Hy-MT3-*, unsloth and Qwen Qwen3.5-4B) that tell them apart.
    const HY_SMALL: &str = "{% for message in loop_messages %}{% if message['role'] == 'user' %}\
        <｜hy_User｜>{{ message['content'] }}{% elif message['role'] == 'assistant' %}<｜hy_Assistant｜>";
    const HY: &str = "{% set ns = namespace(has_head=true) %}{% if loop.index0 == 1 and ns.has_head %}\
        {% set content = content + '<|extra_0|>' %}{% set content = '<|startoftext|>' + content + '<|extra_4|>' %}";
    const QWEN35: &str = "{{- '<|im_start|>assistant\\n' }}{%- if enable_thinking is defined and enable_thinking \
        is true %}{{- '<think>\\n' }}{%- else %}{{- '<think>\\n\\n</think>\\n\\n' }}";

    #[test]
    fn a_template_llama_cpp_gets_wrong_is_recognised() {
        assert_eq!(TurnFormat::detect(HY_SMALL), Some(TurnFormat::HyMtSmall));
        assert_eq!(TurnFormat::detect(HY), Some(TurnFormat::HyMt));
        assert_eq!(TurnFormat::detect(QWEN35), Some(TurnFormat::NoThinkChatMl));
        // Qwen3 2507 and Qwen2.5 have no thinking switch, and the others aren't ChatML
        for other in [
            "<|im_start|>assistant\n<think>\n\n</think>",
            "<start_of_turn>model",
            "",
        ] {
            assert_eq!(TurnFormat::detect(other), None, "{other}");
        }
    }

    #[test]
    fn the_small_hy_mt_puts_each_marker_before_its_text() {
        assert_eq!(
            TurnFormat::HyMtSmall.prompt("", "Hi"),
            "<｜hy_begin▁of▁sentence｜><｜hy_User｜>Hi<｜hy_Assistant｜>"
        );
        assert_eq!(
            TurnFormat::HyMtSmall.prompt("Be brief.", "Hi"),
            "<｜hy_begin▁of▁sentence｜>Be brief.<｜hy_place▁holder▁no▁3｜><｜hy_User｜>Hi<｜hy_Assistant｜>"
        );
    }

    #[test]
    fn hy_mt_starts_the_text_once() {
        assert_eq!(
            TurnFormat::HyMt.prompt("", "Hi"),
            "<|startoftext|>Hi<|extra_0|>"
        );
        assert_eq!(
            TurnFormat::HyMt.prompt("Be brief.", "Hi"),
            "<|startoftext|>Be brief.<|extra_4|>Hi<|extra_0|>"
        );
    }

    #[test]
    fn a_thinking_model_is_given_an_empty_think_block() {
        assert_eq!(
            TurnFormat::NoThinkChatMl.prompt("Be brief.", "Hi\n"),
            "<|im_start|>system\nBe brief.<|im_end|>\n<|im_start|>user\nHi<|im_end|>\n\
             <|im_start|>assistant\n<think>\n\n</think>\n\n"
        );
        assert_eq!(
            TurnFormat::NoThinkChatMl.prompt("", "Hi"),
            "<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"
        );
    }
}
