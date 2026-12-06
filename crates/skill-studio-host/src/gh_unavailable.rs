/// Reports unavailable GitHub tree and commit lookups when the CLI is missing.
pub struct NoGhLookup;

impl skill_studio_core::skill_update_check::SourceTreeLookup for NoGhLookup {
    fn tree_shas_at_head(
        &self,
        _repo: &str,
    ) -> Result<std::collections::HashMap<String, String>, skill_studio_core::CoreError> {
        Err(skill_studio_core::CoreError::new(
            skill_studio_core::ErrorCode::Unsupported,
            "gh is not on PATH",
        ))
    }
}

impl skill_studio_core::skill_update_check::CommitLookup for NoGhLookup {
    fn latest_commit(
        &self,
        _repo: &str,
        _path: &str,
        _at: Option<&str>,
    ) -> Result<
        Option<skill_studio_core::skill_update_check::CommitInfo>,
        skill_studio_core::CoreError,
    > {
        Err(skill_studio_core::CoreError::new(
            skill_studio_core::ErrorCode::Unsupported,
            "gh is not on PATH",
        ))
    }
}
