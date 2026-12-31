//! The `skill-studio` usage skill this server serves (MCP Skills extension,
//! SEP-2640): how to do the main jobs with the tools, read by a client only
//! when an agent needs it. Clients without the extension see one resource.

use rmcp::model::{
    CacheScope, GetSkillResult, ListResourcesResult, ListSkillsResult, ReadResourceResult,
    Resource, ResourceContents, Skill, SkillFrontmatter, SkillResource, SkillResources,
};
use skill_studio_core::frontmatter::parse_frontmatter;

const USAGE_SKILL_URI: &str = "skill://skill-studio/SKILL.md";
const USAGE_SKILL_MD: &str =
    include_str!("../../../plugins/skill-studio/skills/skill-studio/SKILL.md");
const MARKDOWN: &str = "text/markdown";

/// Off with `SKILL_STUDIO_MCP_SKILL=0`, which the plugins set: they carry the
/// same file, and an agent would otherwise list the skill twice.
pub(crate) fn enabled() -> bool {
    std::env::var("SKILL_STUDIO_MCP_SKILL").map_or(true, |value| value != "0")
}

fn name_and_description() -> (String, String) {
    let parsed = parse_frontmatter(USAGE_SKILL_MD);
    let header = parsed.as_frontmatter();
    let field = |value: Option<&String>| value.cloned().unwrap_or_default();
    (
        field(header.and_then(|header| header.name.as_ref())),
        field(header.and_then(|header| header.description.as_ref())),
    )
}

fn usage_skill() -> Skill {
    let (name, description) = name_and_description();
    Skill::new(
        USAGE_SKILL_URI,
        SkillFrontmatter::new(name, description),
        SkillResources::Files(vec![SkillResource::from_bytes(
            USAGE_SKILL_URI,
            USAGE_SKILL_MD.as_bytes(),
        )]),
    )
}

/// `(ttl_ms, cache_scope)` of a result, which protocols before 2026-07-28 lack.
pub(crate) type CacheHints = (Option<u64>, Option<CacheScope>);

pub(crate) fn list_skills((ttl_ms, cache_scope): CacheHints) -> ListSkillsResult {
    ListSkillsResult {
        ttl_ms,
        cache_scope,
        ..ListSkillsResult::with_all_items(vec![usage_skill()])
    }
}

pub(crate) fn get_skill(
    uri: &str,
    (ttl_ms, cache_scope): CacheHints,
) -> Result<GetSkillResult, rmcp::ErrorData> {
    known_uri(uri)?;
    let mut result = GetSkillResult::new(usage_skill());
    result.ttl_ms = ttl_ms;
    result.cache_scope = cache_scope;
    Ok(result)
}

pub(crate) fn list_resources((ttl_ms, cache_scope): CacheHints) -> ListResourcesResult {
    let (name, description) = name_and_description();
    let file = Resource::new(USAGE_SKILL_URI, name)
        .with_description(description)
        .with_mime_type(MARKDOWN)
        .with_size(USAGE_SKILL_MD.len() as u64);
    ListResourcesResult {
        ttl_ms,
        cache_scope,
        ..ListResourcesResult::with_all_items(vec![file])
    }
}

pub(crate) fn read_resource(
    uri: &str,
    (ttl_ms, cache_scope): CacheHints,
) -> Result<ReadResourceResult, rmcp::ErrorData> {
    known_uri(uri)?;
    let text = ResourceContents::text(USAGE_SKILL_MD, USAGE_SKILL_URI).with_mime_type(MARKDOWN);
    let mut result = ReadResourceResult::new(vec![text]);
    result.ttl_ms = ttl_ms;
    result.cache_scope = cache_scope;
    Ok(result)
}

fn known_uri(uri: &str) -> Result<(), rmcp::ErrorData> {
    if uri == USAGE_SKILL_URI {
        return Ok(());
    }
    Err(rmcp::ErrorData::invalid_params(
        format!("This server has only {USAGE_SKILL_URI}"),
        None,
    ))
}
