#[cfg(test)]
mod tests {
    #[test]
    fn workspace_links_core() {
        assert!(!omenmon_core::version().is_empty());
    }
}
