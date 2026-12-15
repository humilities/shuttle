use std::collections::VecDeque;

#[derive(Default)]
pub struct EchoGuard {
    recent: VecDeque<String>,
}

impl EchoGuard {
    pub fn mark(&mut self, text: &str) {
        self.recent.push_back(normalize(text));
        while self.recent.len() > 8 {
            self.recent.pop_front();
        }
    }

    pub fn is_echo(&mut self, text: &str) -> bool {
        let wanted = normalize(text);
        if let Some(index) = self.recent.iter().position(|item| item == &wanted) {
            self.recent.remove(index);
            true
        } else {
            false
        }
    }
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_is_consumed_once() {
        let mut guard = EchoGuard::default();
        guard.mark("hello\r\n");
        assert!(guard.is_echo("hello\n"));
        assert!(!guard.is_echo("hello\n"));
    }
}
