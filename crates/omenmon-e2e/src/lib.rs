pub mod fixtures;
pub mod mocks;
pub mod pipe;
pub mod process;
pub mod safety;
pub mod validators;

pub type Result<T> = std::result::Result<T, String>;

pub fn harness_info() -> &'static str {
    omenmon_core::version()
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_links_core() {
        assert!(!super::harness_info().is_empty());
    }
}
