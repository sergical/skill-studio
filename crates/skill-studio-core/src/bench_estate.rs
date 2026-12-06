//! Deterministic bench estate: a generated home matching the measured shape
//! of a real skill collection (skill-estate-content-facts: 63% global, name
//! lengths p90 33 chars, description lengths median 249 chars, spread across
//! the four harnesses plus the shared `.agents` root). Same `(n, seed)` in,
//! same [`FixtureBuilder`] tree out, so `benches/scan.rs` and any test that
//! generates it agree.
//!
//! Behind the same `cfg` as [`crate::testing`], since it builds on
//! [`FixtureBuilder`] and exists only for benches and tests.

use std::path::PathBuf;

use crate::identity::UNIVERSAL_ROOT_RELATIVE;
use crate::testing::FixtureBuilder;

/// One of the four first-class harnesses, or the shared universal root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Universal,
    Claude,
    Codex,
    OpenCode,
    Pi,
}

const HARNESSES: [Category; 4] = [
    Category::Claude,
    Category::Codex,
    Category::OpenCode,
    Category::Pi,
];

/// A generated bench estate: the fixture tree, plus the relative project
/// directories a [`crate::scope::ProjectSelection::Explicit`] scope needs to
/// see the project-scoped skills, and the per-skill numbers the shape test
/// checks.
#[derive(Debug, Clone)]
pub struct GeneratedEstate {
    /// The fixture tree, home-relative like every [`crate::testing::fixtures`] builder.
    pub builder: FixtureBuilder,
    /// Home-relative project directories, each with a `.git` marker.
    pub project_dirs: Vec<PathBuf>,
    /// Per-skill numbers the shape test measures against skill-estate-content-facts.
    pub stats: EstateStats,
}

impl GeneratedEstate {
    /// Distinct root directories this estate places skills under: each
    /// harness's global and project root (some harnesses share one relative
    /// path for both), plus the shared `.agents/skills` universal root.
    /// Fixed regardless of `n` or how many skills land under each root, so a
    /// test can bound scan work without depending on a run's counts.
    pub fn root_count(&self) -> usize {
        let mut roots = std::collections::HashSet::new();
        for harness in HARNESSES {
            roots.insert(harness_root_path(harness, true));
            roots.insert(harness_root_path(harness, false));
        }
        roots.len() + 1 // + the shared universal root
    }
}

/// The measured shape a bench estate is checked against.
#[derive(Debug, Clone)]
pub struct EstateStats {
    /// Total skills generated.
    pub skill_count: usize,
    /// Skills placed in a global (home-level) root, not a project root.
    pub global_count: usize,
    /// Skills placed under the shared `.agents/skills` root and symlinked
    /// into one harness.
    pub universal_count: usize,
    /// Every skill's frontmatter `name` length, in the order generated.
    pub name_lengths: Vec<usize>,
    /// Every skill's frontmatter `description` length, in the order generated.
    pub description_lengths: Vec<usize>,
}

/// A splitmix64 generator: small, dependency-free, and fully determined by
/// its seed, so two calls with the same `(n, seed)` to [`estate`] walk the
/// exact same sequence of decisions.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed)
    }

    // SplitMix64's own published constants; splitting them into groups
    // would make them harder to check against the reference.
    #[allow(clippy::unreadable_literal)]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }

    /// A value in `[lo, hi)`.
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next_u64() as usize) % (hi - lo)
    }
}

/// In-place Fisher-Yates, so a count-based assignment (e.g. "the first 63%
/// are global") doesn't cluster by index.
fn shuffle<T>(rng: &mut Rng, v: &mut [T]) {
    for i in (1..v.len()).rev() {
        let j = rng.range(0, i + 1);
        v.swap(i, j);
    }
}

const NAME_WORDS: &[&str] = &[
    "lint", "format", "test", "build", "deploy", "review", "audit", "scan", "fetch", "parse",
    "merge", "sync", "validate", "render", "index", "cache", "queue", "trace", "debug", "profile",
    "migrate", "backup", "restore", "notify", "schedule", "filter", "sort", "compress", "encrypt",
    "decrypt",
];

const DESCRIPTION_WORDS: &[&str] = &[
    "automates",
    "reviews",
    "generates",
    "summarizes",
    "checks",
    "extracts",
    "transforms",
    "monitors",
    "coordinates",
    "documents",
    "analyzes",
    "prepares",
    "verifies",
    "schedules",
    "tracks",
    "compares",
    "annotates",
    "packages",
    "migrates",
    "tests",
];

/// Builds a spec-valid kebab-case name of exactly (or one under, when the
/// last word is trimmed at a hyphen) `target_len` characters, prefixed with
/// `s{i:04}` so it is unique across the estate regardless of length.
fn build_name(i: usize, target_len: usize) -> String {
    let prefix = format!("s{i:04}");
    if target_len <= prefix.len() {
        return prefix;
    }
    let filler_target = target_len - prefix.len() - 1;
    let mut filler = String::new();
    let mut w = 0usize;
    while filler.chars().count() < filler_target {
        if !filler.is_empty() {
            filler.push('-');
        }
        filler.push_str(NAME_WORDS[w % NAME_WORDS.len()]);
        w += 1;
    }
    let filler: String = filler.chars().take(filler_target).collect();
    let filler = filler.trim_end_matches('-');
    if filler.is_empty() {
        prefix
    } else {
        format!("{prefix}-{filler}")
    }
}

/// Builds a description of exactly `target_len` characters (spec only
/// requires 1 to 1024 non-empty chars; it need not be a full sentence).
fn build_description(i: usize, target_len: usize) -> String {
    let mut desc = format!("Skill {i:04} helps with");
    let mut w = 0usize;
    while desc.chars().count() < target_len {
        desc.push(' ');
        desc.push_str(DESCRIPTION_WORDS[(i + w) % DESCRIPTION_WORDS.len()]);
        w += 1;
    }
    desc.chars().take(target_len.max(1)).collect()
}

fn harness_root_path(category: Category, is_global: bool) -> &'static str {
    match (category, is_global) {
        (Category::Claude, _) => ".claude/skills",
        (Category::Codex, _) => ".codex/skills",
        (Category::OpenCode, true) => ".config/opencode/skills",
        (Category::OpenCode, false) => ".opencode/skills",
        (Category::Pi, true) => ".pi/agent/skills",
        (Category::Pi, false) => ".pi/skills",
        (Category::Universal, _) => unreachable!("universal skills have no harness root"),
    }
}

/// Places one skill: an ordinary harness skill is a directory with its own
/// `SKILL.md`; a universal skill is a real directory under
/// `.agents/skills` symlinked into one harness root, the same shape
/// `fixtures::basic`'s `gamma` uses.
fn place_skill(
    mut b: FixtureBuilder,
    root_prefix: &str,
    category: Category,
    is_global: bool,
    i: usize,
    name: &str,
    description: &str,
) -> FixtureBuilder {
    let skill_md =
        format!("---\nname: {name}\ndescription: {description}\n---\nBody text for {name}.\n");
    match category {
        Category::Universal => {
            let skill_dir = format!("{root_prefix}{UNIVERSAL_ROOT_RELATIVE}/{name}");
            b = b
                .dir(&skill_dir)
                .file(&format!("{skill_dir}/SKILL.md"), skill_md.as_bytes());
            let harness_root = harness_root_path(HARNESSES[i % HARNESSES.len()], is_global);
            let link = format!("{root_prefix}{harness_root}/{name}");
            // The symlink sits in a directory `harness_root.split('/').count()`
            // levels below `root_prefix` (one per path segment of the root,
            // not counting the skill's own name segment), so climbing back to
            // `root_prefix` takes exactly that many `../`s regardless of
            // whether the harness root is two segments (e.g. `.claude/skills`)
            // or three (e.g. `.config/opencode/skills`).
            let depth = harness_root.split('/').count();
            let ups = "../".repeat(depth);
            let target = format!("{ups}{UNIVERSAL_ROOT_RELATIVE}/{name}");
            b.alias(&link, &target)
        }
        other => {
            let harness_root = harness_root_path(other, is_global);
            let skill_dir = format!("{root_prefix}{harness_root}/{name}");
            b.dir(&skill_dir)
                .file(&format!("{skill_dir}/SKILL.md"), skill_md.as_bytes())
        }
    }
}

/// Generates an `n`-skill home matching skill-estate-content-facts's
/// measured shape, deterministically from `seed`: the same `(n, seed)`
/// always builds the same tree in the same order.
pub fn estate(n: usize, seed: u64) -> GeneratedEstate {
    let mut rng = Rng::new(seed);

    let global_count = ((n as f64) * 0.63).round() as usize;
    let universal_count = ((n as f64) * 0.20).round() as usize;
    let per_harness = (n - universal_count) / HARNESSES.len();

    let mut categories: Vec<Category> = Vec::with_capacity(n);
    categories.extend(std::iter::repeat_n(Category::Universal, universal_count));
    for harness in HARNESSES {
        categories.extend(std::iter::repeat_n(harness, per_harness));
    }
    while categories.len() < n {
        categories.push(Category::Claude);
    }
    shuffle(&mut rng, &mut categories);

    let mut is_global = vec![true; global_count.min(n)];
    is_global.resize(n, false);
    shuffle(&mut rng, &mut is_global);

    // A bulk/tail split, not a smooth distribution: nearest-rank p90 lands
    // squarely inside the tail only when the tail is both past the 90th
    // rank and narrow enough that any rank within it reads close to 33.
    let bulk_count = ((n as f64) * 0.80).round() as usize;
    let tail_count = n - bulk_count;
    let mut name_lengths = Vec::with_capacity(n);
    for _ in 0..bulk_count {
        name_lengths.push(rng.range(8, 28));
    }
    for _ in 0..tail_count {
        name_lengths.push(rng.range(32, 35));
    }
    shuffle(&mut rng, &mut name_lengths);

    let mut description_lengths = Vec::with_capacity(n);
    for i in 0..n {
        let sign: isize = if i % 2 == 0 { 1 } else { -1 };
        let delta = isize::try_from(rng.range(0, 50)).unwrap_or(0);
        description_lengths.push((249 + sign * delta).max(10) as usize);
    }
    shuffle(&mut rng, &mut description_lengths);

    let project_count = n - global_count.min(n);
    let num_projects = project_count.div_ceil(8);

    let mut builder = FixtureBuilder::new();
    let mut project_dirs = Vec::with_capacity(num_projects);
    for k in 0..num_projects {
        let dir = format!("proj{k}");
        builder = builder.dir(&format!("{dir}/.git"));
        project_dirs.push(PathBuf::from(dir));
    }

    let mut project_cursor = 0usize;
    for i in 0..n {
        let root_prefix = if is_global[i] {
            String::new()
        } else {
            let k = project_cursor % num_projects.max(1);
            project_cursor += 1;
            format!("proj{k}/")
        };
        let name = build_name(i, name_lengths[i]);
        let description = build_description(i, description_lengths[i]);
        builder = place_skill(
            builder,
            &root_prefix,
            categories[i],
            is_global[i],
            i,
            &name,
            &description,
        );
    }

    GeneratedEstate {
        builder,
        project_dirs,
        stats: EstateStats {
            skill_count: n,
            global_count: global_count.min(n),
            universal_count,
            name_lengths,
            description_lengths,
        },
    }
}
