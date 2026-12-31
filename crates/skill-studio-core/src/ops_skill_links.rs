//! The `skill_links` operation: links between installed skills, resolved for
//! each agent that has a copy of the linking skill
//! (`docs/spec-skill-links.md` sections 3 and 4).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{Completeness, DeploymentDto, InstalledSkillDto, MissingSkill, ScanRequest};
use crate::error::CoreError;
use crate::harness::{deployment_visible_to, HarnessFacts};
use crate::identity::{AgentId, DeploymentId, ProjectRef, RootKind, RootRef, RootScope};
use crate::listing_cost::disables_reader;
use crate::ops::Operation;
use crate::pack::LinkRecords;
use crate::ports::{FileKind, OpContext, Runtime, ScopeFs, ScopedReads};
use crate::skill_links::{LinkEvidence, LinkStrength, LinkVocabulary, SkillLink, SkillText};
use crate::skill_update_check::run_pooled;

pub(crate) const MAX_FILE_BYTES: u64 = 256 * 1024;
/// Published skills hold over 200 Markdown files (`sentry-instrument`) and
/// nest seven folders deep (`sites`). A folder over either bound is read in
/// part, and one such skill blocks every park suggestion.
const MAX_FILES: usize = 1000;
const MAX_DEPTH: usize = 16;

/// What to report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SkillLinksRequest {
    /// Only links from or to this skill.
    pub skill: Option<String>,
    /// Only this agent's view (`claude-code`, `codex`, ...).
    pub agent: Option<AgentId>,
    /// Only Needs and Hands off links that do not work for some agent.
    pub missing_only: bool,
    /// Show unmatched text candidates. An exact lookup for a target also shows its literal matches.
    pub include_unverified: bool,
}

/// Whether a link works for one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// The agent can open the path or run the skill by name.
    Ok,
    /// No copy of the target anywhere in the scope.
    Missing,
    /// Not found by the name the link uses, but the installation record maps
    /// the same upstream skill to a copy the agent loads under another name.
    /// A shared prefix or suffix alone is not a match.
    Renamed,
    /// The agent has a copy, but it is parked or turned off for it.
    Off,
    /// A copy exists only where this agent does not read it.
    Elsewhere,
    /// The available evidence cannot establish which file the agent reads.
    NotKnown,
}

/// One agent's view of a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentLinkState {
    /// The agent with a working copy of the linking skill.
    pub agent: AgentId,
    /// The working scope in which the agent uses the skill.
    pub scope: RootScope,
    /// Whether the link works for it.
    pub state: LinkState,
}

/// A link with its state for each agent that loads the linking skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedLink {
    /// The skill whose text names the other.
    pub from: String,
    /// The skill it names.
    pub to: String,
    /// How much `from` depends on `to`.
    pub strength: LinkStrength,
    /// For a path link, the path as written.
    pub path: Option<String>,
    /// The line behind the link.
    #[schemars(extend("x-untrusted" = true))]
    pub evidence: LinkEvidence,
    /// Global states and differing project states per agent. The global state is the default for covered projects.
    pub agents: Vec<AgentLinkState>,
}

/// Links between installed skills.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillLinksReport {
    /// Global and project contexts covered by this lookup.
    pub scopes: Vec<RootScope>,
    /// Links, sorted by `from` then `to`.
    pub links: Vec<ResolvedLink>,
    /// Literal command or bold name with no target record. Excluded from link and warning counts.
    pub unverified: Vec<ResolvedLink>,
    /// Skills that list most of their pack. Their list entries never alert.
    pub indexes: Vec<String>,
    /// Needs and Hands off links that do not work, counted once per agent.
    pub broken: usize,
    /// Skills whose folder could not be read: their links are not known,
    /// which is not the same as having none.
    pub not_known: Vec<String>,
    /// Whether every folder was read. A skill in a folder that was not read
    /// has no links here.
    pub completeness: Completeness,
}

/// Reads every installed skill's Markdown, finds its links, and resolves
/// each for every agent that loads the linking skill. Writes nothing.
pub fn skill_links(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillLinksRequest,
) -> Result<SkillLinksReport, CoreError> {
    rt.run(Operation::SkillLinks, ctx, || {
        let inventory = crate::ops::scan(rt, ctx, &ScanRequest::default())?;
        skill_links_in_inventory(rt, ctx, &inventory, req)
    })
}

/// What each skill's text says about other skills, before checking which
/// agents can follow each link.
struct DetectedLinks {
    records: LinkRecords,
    /// Skills whose text could not be read in full.
    not_known: BTreeSet<String>,
    indexes: BTreeSet<String>,
    /// Links per copy, keyed by skill name and real folder; `true` marks an
    /// unverified link.
    by_copy: BTreeMap<(String, PathBuf), Vec<(bool, SkillLink)>>,
}

/// Reads each skill folder's Markdown once and detects the links in it.
fn detect_links_in_inventory(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &crate::dto::Inventory,
    fs: &ScopedReads<'_>,
) -> Result<DetectedLinks, CoreError> {
    // Every skill the scan saw, parked ones included, so a target that is
    // parked or gone from one root is still recognized by name.
    let records = crate::pack::link_records(rt, fs)?;
    let mut names = records.names.clone();
    names.extend(inventory.skills.iter().map(|s| s.name.0.clone()));
    names.extend(inventory.lock_only.iter().map(|s| s.name.0.clone()));
    let mut not_known = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut folders = Vec::new();
    for skill in &inventory.skills {
        ctx.checkpoint()?;
        for copy in skill.deployments.iter().filter(|d| readable(d)) {
            let real = fs
                .canonicalize(&copy.path)
                .unwrap_or_else(|_| copy.path.clone());
            if !rt.scope.contains(&real) {
                not_known.insert(skill.name.0.clone());
            } else if seen.insert((&skill.name.0, real.clone())) {
                folders.push((skill, copy, real));
            }
        }
    }
    let cancel = ctx.cancel.as_ref();
    let reads = run_pooled(folders, cancel, |(skill, copy, real)| {
        let read = read_markdown(fs, &real);
        (skill, copy, real, read)
    });
    ctx.checkpoint()?;
    let mut texts = BTreeMap::new();
    for (skill, copy, real, read) in reads.into_iter().flatten() {
        let name = &skill.name.0;
        if !matches!(read, Some((_, true))) {
            not_known.insert(name.clone());
        }
        if let Some((files, _)) = read {
            let text = SkillText {
                name: name.clone(),
                folder: folder_name(&copy.path),
                pack: pack_of(skill),
                files,
            };
            texts.insert((name.clone(), real), text);
        }
    }
    let vocabulary = LinkVocabulary::new(texts.values(), &names);
    let found = run_pooled(texts.iter().collect(), cancel, |(path, text)| {
        (path.clone(), vocabulary.detect(text))
    });
    ctx.checkpoint()?;
    let mut indexes = BTreeSet::new();
    let mut by_copy = BTreeMap::new();
    for (path, detected) in found.into_iter().flatten() {
        indexes.extend(detected.indexes);
        let refs = detected
            .links
            .into_iter()
            .map(|l| (false, l))
            .chain(detected.unverified.into_iter().map(|l| (true, l)))
            .collect::<Vec<_>>();
        by_copy.insert(path, refs);
    }
    Ok(DetectedLinks {
        records,
        not_known,
        indexes,
        by_copy,
    })
}

/// One link a skill's text makes to another skill, by name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamedSkillLink {
    /// The skill whose text names the other.
    pub from: String,
    /// The skill it names.
    pub to: String,
    /// The strongest way `from` names `to`.
    pub strength: LinkStrength,
}

/// Skill mentions and the skills whose Markdown could not be read in full.
#[derive(Default)]
pub struct NamedSkillLinks {
    /// One verified relationship per source and target.
    pub links: Vec<NamedSkillLink>,
    /// A missing edge for one of these names is inconclusive.
    pub unreadable: BTreeSet<String>,
}

/// The verified links between skills that their text makes, by name and
/// strongest first, without checking which agents can follow each one:
/// what a read needs to name a skill's dependents. It reads each skill
/// folder once; [`skill_links_in_inventory`] also resolves every link per
/// agent and project, which costs far more on a home with many projects.
pub fn skill_links_by_name(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &crate::dto::Inventory,
) -> Result<NamedSkillLinks, CoreError> {
    let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
    let detected = detect_links_in_inventory(rt, ctx, inventory, &fs)?;
    let mut links: Vec<NamedSkillLink> = detected
        .by_copy
        .into_values()
        .flatten()
        .filter(|(unverified, _)| !unverified)
        .map(|(_, link)| NamedSkillLink {
            from: link.from,
            to: link.to,
            strength: link.strength,
        })
        .collect();
    links.sort_by(|a, b| (&a.from, &a.to, a.strength).cmp(&(&b.from, &b.to, b.strength)));
    links.dedup_by(|later, kept| later.from == kept.from && later.to == kept.to);
    Ok(NamedSkillLinks {
        links,
        unreadable: detected.not_known,
    })
}

/// Paths one [`skill_links`] call has already resolved. The same global
/// copies are checked for every agent in every project, so without this the
/// number of `realpath` calls grows with agents times projects.
struct ResolvedPaths<'a> {
    fs: &'a dyn ScopeFs,
    real: RefCell<HashMap<PathBuf, Result<PathBuf, ErrorKind>>>,
    files: RefCell<HashMap<PathBuf, Result<Option<PathBuf>, ErrorKind>>>,
}

impl<'a> ResolvedPaths<'a> {
    fn new(fs: &'a dyn ScopeFs) -> Self {
        Self {
            fs,
            real: RefCell::default(),
            files: RefCell::default(),
        }
    }

    fn real(&self, path: &Path) -> Result<PathBuf, ErrorKind> {
        if let Some(known) = self.real.borrow().get(path) {
            return known.clone();
        }
        let real = self.fs.canonicalize(path).map_err(|err| err.kind());
        self.real
            .borrow_mut()
            .insert(path.to_path_buf(), real.clone());
        real
    }

    /// The real path of the file at `path`, `None` when no file is there.
    fn file(&self, path: PathBuf) -> Result<Option<PathBuf>, ErrorKind> {
        if let Some(known) = self.files.borrow().get(&path) {
            return known.clone();
        }
        let file = match self.fs.canonicalize(&path) {
            Ok(file) => match self.fs.symlink_metadata(&file) {
                Ok(meta) if meta.kind == FileKind::File => Ok(Some(file)),
                Ok(_) => Ok(None),
                Err(err) => Err(err.kind()),
            },
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.kind()),
        };
        self.files.borrow_mut().insert(path, file.clone());
        file
    }
}

/// [`skill_links`] over an inventory the caller already scanned.
fn skill_links_in_inventory(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &crate::dto::Inventory,
    req: &SkillLinksRequest,
) -> Result<SkillLinksReport, CoreError> {
    let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
    let DetectedLinks {
        records,
        not_known,
        indexes,
        by_copy,
    } = detect_links_in_inventory(rt, ctx, inventory, &fs)?;
    let paths = ResolvedPaths::new(&fs);
    let agents: Vec<&HarnessFacts> = rt
        .ports
        .catalog
        .facts
        .iter()
        .filter(|facts| req.agent.as_ref().is_none_or(|agent| agent == &facts.id))
        .collect();
    // One row per distinct way a copy names the target, so an agent whose
    // copy runs it is not hidden behind another copy that only mentions it.
    let scopes: Vec<_> = std::iter::once(RootScope::Global)
        .chain(
            inventory
                .projects
                .iter()
                .map(|p| RootScope::Project(ProjectRef(p.clone()))),
        )
        .collect();
    let mut grouped = BTreeMap::new();
    for from in &inventory.skills {
        for facts in &agents {
            for scope in &scopes {
                let copies: Vec<_> = from
                    .deployments
                    .iter()
                    .filter(|d| same_scope(&d.root.scope, scope) && agent_loads_copy(d, facts))
                    .collect();
                let files: BTreeSet<_> = copies
                    .iter()
                    .map(|d| d.resolved_path.as_ref().unwrap_or(&d.path))
                    .collect();
                for copy in &copies {
                    let real = copy.resolved_path.as_ref().unwrap_or(&copy.path);
                    let real = paths.real(real).unwrap_or_else(|_| real.clone());
                    for (unverified, link) in by_copy
                        .get(&(from.name.0.clone(), real))
                        .into_iter()
                        .flatten()
                    {
                        let wanted = req
                            .skill
                            .as_ref()
                            .is_none_or(|s| *s == link.from || *s == link.to);
                        if !wanted {
                            continue;
                        }
                        let state = if *unverified || files.len() > 1 {
                            LinkState::NotKnown
                        } else {
                            resolve(
                                &paths,
                                copy,
                                link,
                                &inventory.skills,
                                facts,
                                &records,
                                scope,
                            )
                        };
                        let state = if inventory.completeness == Completeness::Partial
                            && state != LinkState::Ok
                        {
                            LinkState::NotKnown
                        } else {
                            state
                        };
                        let row = grouped
                            .entry((
                                *unverified,
                                link.from.clone(),
                                link.to.clone(),
                                link.strength,
                                link.evidence.file.clone(),
                                link.evidence.line,
                                link.evidence.text.clone(),
                                link.path.clone(),
                            ))
                            .or_insert_with(|| ResolvedLink {
                                from: link.from.clone(),
                                to: link.to.clone(),
                                strength: link.strength,
                                path: link.path.clone(),
                                evidence: link.evidence.clone(),
                                agents: Vec::new(),
                            });
                        if let Some(previous) = row
                            .agents
                            .iter_mut()
                            .find(|a| a.agent == facts.id && a.scope == *scope)
                        {
                            if previous.state != state {
                                previous.state = LinkState::NotKnown;
                            }
                        } else {
                            row.agents.push(AgentLinkState {
                                agent: facts.id.clone(),
                                scope: scope.clone(),
                                state,
                            });
                        }
                    }
                }
            }
        }
    }
    // A skill that is gone can still be named by others; a typo is not.
    if let Some(name) = &req.skill {
        if grouped.is_empty() && !inventory.skills.iter().any(|s| s.name.0 == *name) {
            return Err(inventory.missing_skill(name));
        }
    }
    let mut report = SkillLinksReport {
        scopes,
        indexes: indexes.into_iter().collect(),
        // A skill that was not read can hold a link this report misses.
        completeness: if not_known.is_empty() {
            inventory.completeness
        } else {
            Completeness::Partial
        },
        not_known: not_known.into_iter().collect(),
        ..SkillLinksReport::default()
    };
    for ((unverified, ..), mut link) in grouped {
        let global: BTreeMap<_, _> = link
            .agents
            .iter()
            .filter(|a| a.scope == RootScope::Global)
            .map(|a| (a.agent.clone(), a.state))
            .collect();
        link.agents
            .retain(|a| a.scope == RootScope::Global || global.get(&a.agent) != Some(&a.state));
        if unverified {
            if !req.missing_only && (req.include_unverified || req.skill.as_ref() == Some(&link.to))
            {
                report.unverified.push(link);
            }
            continue;
        }
        let strong = matches!(link.strength, LinkStrength::Needs | LinkStrength::HandsOff);
        let broken = link
            .agents
            .iter()
            .filter(|a| !matches!(a.state, LinkState::Ok | LinkState::NotKnown))
            .map(|a| &a.agent)
            .collect::<BTreeSet<_>>()
            .len();
        if strong {
            report.broken += broken;
        }
        if !req.missing_only || (strong && broken > 0) {
            report.links.push(link);
        }
    }
    Ok(report)
}

/// The pack a skill came from, for the index rule. Skills with no known
/// source share no pack: grouping every manual install together would let
/// unrelated skills hide an index.
fn pack_of(skill: &InstalledSkillDto) -> Option<String> {
    (!skill.source.is_empty() && skill.source != "manual").then(|| skill.source.clone())
}

/// The copy is where an agent can find it: not parked, and no broken link.
pub(crate) fn readable(d: &DeploymentDto) -> bool {
    !d.symlink_is_broken && d.root.kind != RootKind::Parked
}

/// The agent loads this copy: it reads its root, and the copy is neither
/// parked nor turned off for it.
pub(crate) fn agent_loads_copy(d: &DeploymentDto, facts: &HarnessFacts) -> bool {
    readable(d) && deployment_visible_to(d, facts) && !off_for(d, facts)
}

/// Turned off for this agent: by a setting that agent owns, by Skill Studio
/// moving it aside, as a disabled reader of a folder it does not own, or
/// with the plugin it came with.
pub(crate) fn off_for(d: &DeploymentDto, facts: &HarnessFacts) -> bool {
    d.disabled_by
        .is_some_and(|by| disables_reader(by, &facts.id))
        || d.disabled_readers.contains(&facts.id)
        || plugin_is_off(d, &facts.id)
}

/// Whether `d` is in the plugin cache of `agent`, which has that plugin off.
pub(crate) fn plugin_is_off(d: &DeploymentDto, agent: &AgentId) -> bool {
    matches!(&d.root.kind, RootKind::PluginCache(owner) if owner == agent)
        && d.plugin
            .as_ref()
            .is_some_and(|from| from.enabled == Some(false))
}

fn same_scope(target: &RootScope, from: &RootScope) -> bool {
    *target == RootScope::Global || target == from
}

fn resolve(
    paths: &ResolvedPaths<'_>,
    from: &DeploymentDto,
    link: &SkillLink,
    skills: &[InstalledSkillDto],
    facts: &HarnessFacts,
    records: &LinkRecords,
    scope: &RootScope,
) -> LinkState {
    if let Some(path) = &link.path {
        // Extraction admits only a sibling path relative to the linking file.
        let sibling = path.trim_start_matches("../");
        let lookup = |base: &Path| match base.parent() {
            Some(parent) => paths.file(parent.join(sibling)),
            None => Ok(None),
        };
        let physical = || paths.real(&from.path).and_then(|p| lookup(&p));
        let opened = match facts.id.as_str() {
            "claude-code" => lookup(&from.path),
            "codex" => physical(),
            _ => match (lookup(&from.path), physical()) {
                (Ok(left), Ok(right)) if left == right => Ok(left),
                _ => return LinkState::NotKnown,
            },
        };
        match opened {
            Ok(Some(_)) => return LinkState::Ok,
            Err(_) => return LinkState::NotKnown,
            Ok(None) => {}
        }
    }
    let target = skills.iter().find(|s| s.name.0 == link.to);
    if link.path.is_none() {
        if skill_loaded(target, facts, scope) {
            return LinkState::Ok;
        }
        if records.renamed(
            &link.to,
            &link.from,
            &from.root.scope,
            scope,
            |name, scope| {
                skills.iter().any(|s| {
                    s.name.0 == name
                        && s.deployments
                            .iter()
                            .any(|d| &d.root.scope == scope && agent_loads_copy(d, facts))
                })
            },
        ) {
            return LinkState::Renamed;
        }
    }
    missing_state(target, facts, scope)
}

fn skill_loaded(
    target: Option<&InstalledSkillDto>,
    facts: &HarnessFacts,
    scope: &RootScope,
) -> bool {
    target.is_some_and(|skill| {
        skill
            .deployments
            .iter()
            .any(|d| same_scope(&d.root.scope, scope) && agent_loads_copy(d, facts))
    })
}

/// What kept an agent from loading a target, after checking the literal name.
fn missing_state(
    target: Option<&InstalledSkillDto>,
    facts: &HarnessFacts,
    scope: &RootScope,
) -> LinkState {
    let scoped = |d: &&DeploymentDto| same_scope(&d.root.scope, scope);
    let Some(target) = target.filter(|t| t.deployments.iter().any(|d| !d.symlink_is_broken)) else {
        return LinkState::Missing;
    };
    let held = target.deployments.iter().filter(scoped).any(|d| {
        d.root.kind == RootKind::Parked || (deployment_visible_to(d, facts) && off_for(d, facts))
    });
    if held {
        LinkState::Off
    } else if target.deployments.is_empty() {
        LinkState::Missing
    } else {
        LinkState::Elsewhere
    }
}

/// Check each agent that reads the copy. A filtered scan knows only the
/// roots of skipped folders, so give the target the benefit of the doubt
/// if the agent could read it there.
pub(crate) fn missing_skills(
    agents: &[&HarnessFacts],
    skills: &BTreeMap<String, InstalledSkillDto>,
    skipped: &HashMap<String, Vec<RootRef>>,
    refs: &HashMap<DeploymentId, Vec<SkillLink>>,
) -> HashMap<DeploymentId, Vec<MissingSkill>> {
    let mut missing = HashMap::new();
    for (from, copy) in skills
        .values()
        .flat_map(|skill| skill.deployments.iter().map(move |copy| (skill, copy)))
    {
        let Some(refs) = refs.get(&copy.id).filter(|_| readable(copy)) else {
            continue;
        };
        let readers: Vec<_> = agents
            .iter()
            .copied()
            .filter(|facts| agent_loads_copy(copy, facts))
            .collect();
        // Only a per-skill link can leave the scanned root. An alias
        // for the whole home or skills root keeps the same siblings.
        let external_link = copy.is_symlink
            && copy
                .resolved_path
                .as_ref()
                .is_some_and(|dir| dir.parent() != copy.path.parent());
        let mut found: Vec<MissingSkill> = Vec::new();
        for reference in refs {
            let to = reference.to.as_str();
            if to == from.name.0
                || (reference.path.is_some() && external_link)
                || found.iter().any(|known| known.name == to)
            {
                continue;
            }
            let scope = &copy.root.scope;
            // Judge installation from the inventory alone. Never open a
            // path supplied by the text. The links report checks individual files.
            let target = skills.get(to);
            let agents: Vec<AgentId> = readers
                .iter()
                .filter(|facts| {
                    let possible = skipped.get(to).is_some_and(|roots| {
                        roots.iter().any(|root| {
                            let visible = match &root.kind {
                                RootKind::Parked => true,
                                RootKind::PluginCache(id) => *id == facts.id,
                                kind => crate::harness::root_visible_to(kind, facts),
                            };
                            visible && same_scope(&root.scope, scope)
                        })
                    });
                    !possible
                        && !skill_loaded(target, facts, scope)
                        && matches!(
                            missing_state(target, facts, scope),
                            LinkState::Missing | LinkState::Elsewhere
                        )
                })
                .map(|facts| facts.id.clone())
                .collect();
            if !agents.is_empty() {
                found.push(MissingSkill {
                    name: to.to_string(),
                    file: reference.evidence.file.clone(),
                    line: reference.evidence.line,
                    runs: reference.path.is_none(),
                    agents,
                });
            }
        }
        if !found.is_empty() {
            missing.insert(copy.id.clone(), found);
        }
    }
    missing
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// The `.md` files of one skill folder, as `(path with /, text)`, and
/// whether every file was read in full. `None` when the folder itself cannot
/// be read.
fn read_markdown(fs: &ScopedReads<'_>, root: &Path) -> Option<(Vec<(String, String)>, bool)> {
    let mut out = Vec::new();
    let mut complete = true;
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    let mut first = true;
    while let Some((dir, rel, depth)) = stack.pop() {
        let entries = match fs.read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if first => return None,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        first = false;
        for entry in entries {
            if is_excluded(&entry.name, true) {
                continue;
            }
            let path = dir.join(&entry.name);
            let name = if rel.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel}/{}", entry.name)
            };
            let (path, kind) = if entry.kind == FileKind::Symlink {
                // ScopedReads checks the resolved path before inspecting its type.
                let Ok((target, kind)) = fs.canonicalize(&path).and_then(|target| {
                    fs.symlink_metadata(&target)
                        .map(|facts| (target, facts.kind))
                }) else {
                    complete = false;
                    continue;
                };
                // A skill's header can be managed anywhere. Any other link
                // reads only what the folder walk itself would read.
                if name != "SKILL.md" && in_excluded_folder(&target, root) {
                    continue;
                }
                // A linked directory can contain Markdown or lead back to this folder.
                // Keep the evidence incomplete without traversing another directory tree.
                if kind == FileKind::Dir {
                    complete = false;
                    continue;
                }
                (target, kind)
            } else {
                (path, entry.kind)
            };
            match kind {
                FileKind::Dir if depth < MAX_DEPTH => stack.push((path, name, depth + 1)),
                FileKind::Dir => complete = false,
                FileKind::File if is_markdown(&entry.name) => {
                    if out.len() >= MAX_FILES {
                        complete = false;
                        continue;
                    }
                    match fs.read_capped(&path, MAX_FILE_BYTES + 1) {
                        Ok(bytes) if bytes.len() as u64 <= MAX_FILE_BYTES => {
                            out.push((name, String::from_utf8_lossy(&bytes).into_owned()));
                        }
                        _ => complete = false,
                    }
                }
                _ if is_markdown(&entry.name) => complete = false,
                _ => {}
            }
        }
    }
    out.sort();
    Some((out, complete))
}

/// Folders whose text is not the skill's: vendored packages, and hidden
/// folders inside the skill. A dotfiles folder outside it can hold its text.
fn is_excluded(name: &str, inside_skill: bool) -> bool {
    name == "node_modules" || (inside_skill && name.starts_with('.'))
}

/// `target`, a resolved link in the skill folder `root`, is in a folder the
/// walk of `root` skips. The part of the path they share does not count.
fn in_excluded_folder(target: &Path, root: &Path) -> bool {
    let shared = target
        .components()
        .zip(root.components())
        .take_while(|(a, b)| a == b)
        .count();
    target.components().skip(shared).any(|part| {
        is_excluded(
            &part.as_os_str().to_string_lossy(),
            target.starts_with(root),
        )
    })
}

fn is_markdown(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}
