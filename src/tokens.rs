use tiktoken_rs::CoreBPE;

/// Token counter using o200k_base encoding (closest available approximation
/// to Claude's tokenizer).
pub struct TokenCounter {
    bpe: CoreBPE,
}

impl Default for TokenCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenCounter {
    pub fn new() -> Self {
        Self {
            bpe: tiktoken_rs::o200k_base().expect("failed to load o200k_base tokenizer"),
        }
    }

    /// Count the number of tokens in the given text.
    pub fn count(&self, text: &str) -> usize {
        self.bpe.encode_ordinary(text).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_tokens() {
        let counter = TokenCounter::new();
        let count = counter.count("fn main() { println!(\"hello\"); }");
        assert!(count > 0);
        assert!(count < 20); // sanity check
    }

    #[test]
    fn empty_string() {
        let counter = TokenCounter::new();
        assert_eq!(counter.count(""), 0);
    }
}
