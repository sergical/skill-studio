#!/usr/bin/env python3
"""Configurable merge proof and risk classification. Requires Python 3.11+."""
import argparse
from datetime import date
import fnmatch
import hashlib
import json
import os
from pathlib import Path
import posixpath
import re
import subprocess
import sys
import tomllib

sys.modules.setdefault('gate', sys.modules[__name__])

TIERS = ['ship', 'show', 'stop']


def run(*args, cwd=None, env=None):
    return subprocess.check_output(args, cwd=cwd, env=env, text=True).strip()


def git(*args):
    return run('git', *args)


def config():
    return tomllib.loads(Path('.gate/config.toml').read_text())


def gh(endpoint, method='GET', data=None):
    args = ['gh', 'api', '--method', method, endpoint]
    if data is not None:
        args += ['--input', '-']
    return json.loads(subprocess.check_output(args, input=json.dumps(data) if data is not None else None, text=True))


def pages(endpoint):
    return json.loads(run('gh', 'api', '--paginate', '--slurp', endpoint))


def read_at(ref, path):
    result = subprocess.run(['git', 'show', f'{ref}:{path}'], capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else ''


def matches(path, patterns):
    return any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns)


def adds(pattern, base, head, path):
    """True when a line that the PR adds or changes in this file matches the pattern."""
    diff = subprocess.check_output(['git', '--literal-pathspecs', 'diff', '-U0', base, head, '--', path]).decode('utf-8', 'replace')
    return any(line.startswith('+') and re.search(pattern, line[1:]) for line in diff.partition('\n@@')[2].split('\n'))


def values(text, keys):
    data = json.loads(text) if text else {}
    return [data.get(key) for key in keys]


def classify(cfg, base, head='HEAD', raise_to=None, reason=None):
    # -z gives raw names. Without it, git quotes a name with a backslash or a
    # control character, and the quoted name matches no rule.
    files = [f for f in subprocess.check_output(['git', 'diff', '--name-only', '--no-renames', '-z', base, head], text=True).split('\0') if f]
    hits = []
    if shortens_owner_list(read_at(base, '.gate/config.toml'), read_at(head, '.gate/config.toml')):
        hits.append({'rule': 'policy-change', 'tier': 'stop', 'files': ['.gate/config.toml']})
    migrations = cfg.get('additive_migrations', {})
    for rule in cfg.get('rules', []):
        affected = [p for p in files if matches(p, rule['paths']) and not matches(p, rule.get('except', []))]
        if 'adds' in rule:
            affected = [p for p in affected if adds(rule['adds'], base, head, p)]
        if 'keys' in rule:
            affected = [p for p in affected if values(read_at(base, p), rule['keys']) != values(read_at(head, p), rule['keys'])]
        if affected and rule['id'] == migrations.get('rule') and additive_migration(migrations, base, head, affected):
            hits.append({'rule': rule['id'], 'tier': 'ship', 'files': affected, 'reason': 'a migration that only adds'})
        elif affected:
            hits.append({'rule': rule['id'], 'tier': rule['tier'], 'files': affected})
    for path in files:
        if not matches(path, cfg.get('version_files', []) + cfg.get('dependency_files', [])):
            continue
        old, new = read_at(base, path), read_at(head, path)
        if matches(path, cfg.get('version_files', [])):
            # A new manifest is a new part of the repo, not a new version of it.
            if old and version(path, old) != version(path, new):
                hits.append({'rule': 'version', 'tier': 'stop', 'files': [path]})
        if path.endswith('package.json') and old and new and json.loads(old).get('scripts') != json.loads(new).get('scripts'):
            hits.append({'rule': 'check-scripts', 'tier': 'show', 'files': [path]})
        if path.endswith('package.json') and installers(old) != installers(new):
            hits.append({'rule': 'dependencies', 'tier': 'stop', 'files': [path]})
        if matches(path, cfg.get('dependency_files', [])):
            before, after = dependencies(path, old), dependencies(path, new)
            if before != after:
                stops = adds_outside_package(path, before, after, locked_names(cfg, base, path.endswith('.toml')))
                hits.append({'rule': 'dependencies', 'tier': 'stop' if stops else 'show', 'files': [path]})
    for path in files:
        if matches(path, cfg.get('lock_files', [])):
            hits.append({'rule': 'dependencies', 'tier': 'stop' if lock_adds_outside_code(base, head, path) else 'show', 'files': [path]})
        if Path(path).name == 'pnpm-workspace.yaml':
            hits.append({'rule': 'dependencies', 'tier': 'show' if workspace_only_updates(read_at(base, path), read_at(head, path)) else 'stop', 'files': [path]})
    # A rule in `told` merges after the review. The PR gets the `told:owner`
    # label, and the owner reads the list at the next release.
    told = sorted({h['rule'] for h in hits if h['tier'] == 'stop' and h['rule'] in cfg.get('told', [])})
    for hit in hits:
        if hit['rule'] in told:
            hit['tier'] = 'show'
    tier = max((h['tier'] for h in hits), key=TIERS.index, default='ship')
    if raise_to:
        if not reason:
            raise ValueError('--raise requires --reason')
        if TIERS.index(raise_to) < TIERS.index(tier):
            raise ValueError('The minimum tier cannot be lowered')
        hits.append({'rule': 'manual', 'tier': raise_to, 'reason': reason})
        tier = raise_to
    return {'tier': tier, 'told': told, 'reasons': hits, 'needs_you': needs_you(cfg, hits), 'base': base, 'head': git('rev-parse', head)}


def shortens_owner_list(old, new):
    """True when the new config makes the owner wait for less than the old one did."""
    def waits(text):
        cfg = tomllib.loads(text) if text else {}
        told = set(cfg.get('told', []))
        rules = [r for r in cfg.get('rules', []) if r['tier'] == 'stop' and r['id'] not in told]
        return rules, told, {(key, entry) for key in ['version_files', 'dependency_files', 'lock_files'] for entry in cfg.get(key, [])}
    try:
        (rules, told, files), (new_rules, new_told, new_files) = waits(old), waits(new)
    except (tomllib.TOMLDecodeError, KeyError, TypeError):
        return True
    # A rule still waits when a new rule has all its paths and is otherwise the same.
    def kept(rule):
        rest = {k: v for k, v in rule.items() if k != 'paths'}
        return any(set(rule['paths']) <= set(n['paths']) and rest == {k: v for k, v in n.items() if k != 'paths'} for n in new_rules)
    return bool(not all(kept(r) for r in rules) or new_told - told or files - new_files)


def locked_names(cfg, base, cargo):
    """The outside packages that a lockfile holds before the PR: crates, or npm packages."""
    names = set()
    for path in git('ls-tree', '-r', '--name-only', '-z', base).split('\0'):
        if not matches(path, cfg.get('lock_files', [])) or path.endswith('Cargo.lock') != cargo:
            continue
        if cargo:
            # Our own crates have no source line.
            pattern = r'^name = "([^"]+)"\nversion = .*\nsource = '
        elif path.endswith('.json'):
            pattern = r'"resolved": "https://registry\.npmjs\.org/((?:@[^/"]+/)?[^/"]+)/-/'
        else:
            pattern = r"^  '?((?:@[^/'\s]+/)?[^@/'\s]+)@.*:\n    resolution:"
        names |= set(re.findall(pattern, read_at(base, path), re.M))
    return names


def adds_outside_package(path, before, after, known):
    """True when a manifest names an outside package that no lockfile holds yet, or
    takes a package from a new place outside the registry (a git URL, a tarball,
    a folder outside the repo). A new version of a package we use is an update."""
    overrides = ('overrides/', 'resolutions/', 'pnpm/overrides/')
    # Without an override that swapped a package, the replaced package returns.
    if any(source(spec) and source(after.get(k, '')) is None for k, spec in before.items() if k.startswith(overrides)):
        return True
    for key, spec in after.items():
        place = source(spec)
        same_place = key in before and source(before[key]) == place and not own_code(path, before[key])
        if same_place or own_code(path, spec):
            continue
        if place is None:
            # An override with a plain version adds nothing on its own.
            name = None if key.startswith(overrides) else re.split(r'ependencies/', key, maxsplit=1)[-1]
        elif isinstance(place, dict) and set(place) == {'package'}:
            name = place['package']
        elif isinstance(place, str) and place.startswith('npm:'):
            name = place[4:]
        else:
            return True
        if name and name not in known:
            return True
    return False


def own_code(path, spec):
    """A package in this repo: pnpm's `workspace:`, a Cargo entry that points at
    the workspace table, or a Cargo path that stays in the repo."""
    if not isinstance(spec, dict):
        return str(spec).startswith('workspace:')
    if 'path' in spec and not {'git', 'registry'} & set(spec):
        target = posixpath.normpath(posixpath.join(posixpath.dirname(path), spec['path']))
        return not (posixpath.isabs(target) or target.split('/')[0] == '..')
    return spec.get('workspace') is True


# The lines of pnpm-workspace.yaml that only choose a version of a package.
WORKSPACE_UPDATES = {
    'overrides:': r"""  (?:"[^"\\]+"|'[^']+'|[\w@/.-]+): (?P<q>["']?)(?P<version>[^"'#]+?)(?P=q)(?: +#.*)?""",
    'minimumReleaseAgeExclude:': r"""  - (?P<q>["']?)@?[\w./-]+@(?P<version>\d[\w.+-]*)(?P=q)(?: +#.*)?""",
}


def workspace_only_updates(before, after):
    """True when the changed lines pin a version, or let one exact version skip
    the release-age wait. Every other setting can bring in or run outside code."""
    def sections(text):
        found, name = {}, ''
        for line in text.split('\n'):
            if line.strip() and not line.lstrip(' ').startswith('#'):
                if not line.startswith(' '):
                    name = line
                found.setdefault(name, []).append(line)
        return found
    old, new = sections(before), sections(after)
    for name in set(old) | set(new):
        for line in (set(old.get(name, [])) ^ set(new.get(name, []))) - {name}:
            entry = re.fullmatch(WORKSPACE_UPDATES.get(name, r'(?!)'), line)
            if not entry or not version_range(entry['version']) or re.search(r'[^\x20-\x7e]', line):
                return False
        if name not in WORKSPACE_UPDATES and old.get(name) != new.get(name):
            return False
    return True


TABLE = r'(?:"public"\.)?"(?P<t>\w+)"'
COLUMN_TYPE = (r'(?:text|uuid|boolean|integer|bigint|smallint|real|double precision|jsonb|json|date|bytea|interval'
               r'|timestamptz|timestamp(?: \(\d\))?(?: with(?:out)? time zone)?'
               r'|(?:varchar|character varying|char|numeric)(?: ?\(\d+(?:, ?\d+)?\))?)(?:\[\])?')
CONSTANT = rf"-?\d+(?:\.\d+)?|'\?'(?:::{COLUMN_TYPE})?|true|false|null"


def statements(sql):
    """Split SQL the way drizzle and then PostgreSQL read it: drizzle sends each
    chunk between `--> statement-breakpoint` markers as its own command, even a
    marker inside a comment or string. PostgreSQL drops `--` comments and keeps
    quoted text whole. Each string literal comes back as '?'. None when the text
    holds what this reader does not model: anything but printable ASCII, tabs and
    line breaks, block comments, dollar quotes, backslashes, or a quoted name
    that is not letters, digits and underscores."""
    if re.search(r'[^\t\n\r\x20-\x7e]|/\*|\$|\\', sql):
        return None
    out = []
    for chunk in sql.split('--> statement-breakpoint'):
        part = chunk_statements(chunk)
        if part is None:
            return None
        out += part
    return out


def chunk_statements(sql):
    out, current, i = [], '', 0
    while i < len(sql):
        c = sql[i]
        if c in '\'"':
            j = i + 1
            while True:
                j = sql.find(c, j)
                if j < 0:
                    return None
                if sql[j + 1:j + 2] != c:
                    break
                j += 2
            if c == '"' and not re.fullmatch(r'\w+', sql[i + 1:j]):
                return None
            current += sql[i:j + 1] if c == '"' else "'?'"
            i = j + 1
        elif sql.startswith('--', i):
            end = re.compile(r'[\r\n]').search(sql, i)
            i = end.start() if end else len(sql)
        elif c == ';':
            out.append(current)
            current, i = '', i + 1
        else:
            current, i = current + c, i + 1
    return [' '.join(x.split()) for x in out + [current] if x.strip()]


def balanced(text):
    depth = 0
    for c in text:
        depth += {'(': 1, ')': -1}.get(c, 0)
        if depth < 0:
            return False
    return depth == 0


def adds_only(sql):
    """True when each statement adds a table, an index or foreign key on a table the
    same file creates, or a column that is nullable or has a constant default."""
    parts = statements(sql)
    if not parts:
        return False
    tables = [re.fullmatch(rf'CREATE TABLE {TABLE} \((?P<body>.*)\)', s, re.I) for s in parts]
    created = {m['t'] for m in tables if m and balanced(m['body'])}
    for s, table in zip(parts, tables):
        if table and table['t'] in created:
            continue
        on_new = (re.fullmatch(rf'CREATE (?:UNIQUE )?INDEX (?:IF NOT EXISTS )?"\w+" ON {TABLE}(?: USING \w+)? \(.*\)(?: WHERE .*)?', s, re.I)
                  or re.fullmatch(rf'ALTER TABLE {TABLE} ADD CONSTRAINT "\w+" FOREIGN KEY \([^()]*\) REFERENCES (?:"public"\.)?"\w+" ?\([^()]*\)'
                                  r'(?: ON (?:DELETE|UPDATE) (?:no action|cascade|set null|set default|restrict))*', s, re.I))
        if on_new and on_new['t'] in created:
            continue
        column = re.fullmatch(rf'ALTER TABLE {TABLE} ADD COLUMN (?:IF NOT EXISTS )?"\w+" {COLUMN_TYPE}(?: DEFAULT (?P<v>{CONSTANT}))?(?P<required> NOT NULL)?', s, re.I)
        if column and ((column['v'] and column['v'].lower() != 'null') or not column['required']):
            continue
        return False
    return True


def additive_migration(spec, base, head, files):
    """True when the matched files are new migrations that only add, their new
    snapshots, schema files, and journal entries appended after every older one."""
    out = subprocess.check_output(['git', 'diff', '--name-status', '--no-renames', '-z', base, head], text=True).split('\0')
    status = dict(zip(out[1::2], out[0::2]))
    folder, journal = Path(spec['dir']), spec['journal']
    sql = [f for f in files if status.get(f) == 'A' and Path(f).parent == folder and f.endswith('.sql')]
    for f in files:
        if f in sql or f == journal and status.get(f) == 'M' or f in spec.get('schema', []) and status.get(f) == 'M':
            continue
        if status.get(f) == 'A' and Path(f).parent == folder / 'meta' and f.endswith('_snapshot.json'):
            continue
        return False
    if not sql or journal not in files or not all(adds_only(read_at(head, f)) for f in sql):
        return False
    try:
        before = json.loads(read_at(base, journal))['entries']
        after = json.loads(read_at(head, journal))['entries']
        added = after[len(before):]
        times = [max((e['when'] for e in before), default=float('-inf'))] + [e['when'] for e in added]
        return (after[:len(before)] == before and sorted(str(folder / f"{e['tag']}.sql") for e in added) == sorted(sql)
                and all(a < b for a, b in zip(times, times[1:])))
    except (ValueError, KeyError, TypeError):
        return False


def needs_you(cfg, hits):
    """One entry per stop rule: what the owner decides, why a person must, and the files."""
    texts, grouped = cfg.get('owner', {}), {}
    for hit in hits:
        if hit['tier'] != 'stop':
            continue
        text = texts.get(hit['rule'], {})
        if not (str(text.get('ask', '')).strip() and str(text.get('why', '')).strip()):
            text = {
                'ask': hit.get('reason') or f"Merge this PR? Rule `{hit['rule']}` matched.",
                'why': 'An agent raised this PR to stop by hand.' if hit['rule'] == 'manual'
                else f"`.gate/config.toml` has no complete [owner.{hit['rule']}] text yet.",
            }
        item = grouped.setdefault(hit['rule'], {'rule': hit['rule'], 'ask': text['ask'], 'why': text['why'], 'files': []})
        item['files'] += [f for f in hit.get('files', []) if f not in item['files']]
    return list(grouped.values())


# The shapes pnpm writes. A key is single-quoted or a plain name; a plain
# version may carry peer versions in parentheses.
LOCK_KEY = r"(?:'[^'\t]*'|[A-Za-z0-9_/.^~-][^\s:]*)"
LOCK_LINK = r"link:([^\s'\"\\]+)"
PEER = r"\([\w@/.+=-]+\)"


def lockfile_outside_link_targets(path, text):
    """Resolve pnpm's importer links relative to the lockfile and importer.

    Raise if a link or its importer is outside the block syntax we understand.
    A lockfile can have a separate pnpm bootstrap document before the workspace.
    """
    outside, importers = set(), set()
    in_importers, importer = False, None
    for line in text.split('\n'):
        if not line.strip() or line.lstrip(' ').startswith('#'):
            continue
        if not line.startswith(' '):
            in_importers = line == 'importers:'
            importer = None
            importers.clear()
        elif in_importers and not line.startswith('    '):
            entry = re.fullmatch(rf'  ({LOCK_KEY}):( \{{\}})?', line)
            if not entry:
                raise ValueError('Cannot parse pnpm lockfile importer')
            folder = entry[1].strip("'")
            if not re.fullmatch(r'[\w./@+~-]+', folder) or folder in importers:
                raise ValueError('Cannot parse pnpm lockfile importer path')
            importers.add(folder)
            importer = None if entry[2] else folder
        elif in_importers and importer is None:
            raise ValueError('Missing pnpm lockfile importer for nested entries')
        if 'link:' not in line or not re.search(r'(?<![\w.-])link:', line):
            continue
        link = re.fullmatch(rf'        (?:version|specifier): {LOCK_LINK}', line)
        if not link or importer is None:
            raise ValueError('Cannot resolve pnpm lockfile link')
        target = posixpath.normpath(posixpath.join(posixpath.dirname(path), importer, link[1]))
        if posixpath.isabs(target) or target == '..' or target.startswith('../'):
            outside.add(target)
    return outside


def plain_version(value):
    """A version, with peer versions in parentheses that may nest:
    `1.0.0(@types/react-dom@19.3.0(@types/react@19.3.0))`."""
    while re.search(PEER, value):
        value = re.sub(PEER, '', value)
    return re.fullmatch(r'\d[\w.+-]*', value) is not None


def version_range(value):
    """A semver range such as `^18 || ^19` or `'>=3.2.0'`, as peer and
    override entries hold. A range resolves from the registry; it cannot name
    a path, a URL or another package, which need `:`, `/` or `@`."""
    if len(value) > 1 and value[0] == value[-1] == "'":
        value = value[1:-1]
    return re.fullmatch(r'[\w.^~<>=|* +-]+', value) is not None


# Keys whose value does not choose the code that installs: pnpm checks a
# specifier against the manifest, and the rest describe a package.
FREE_VALUE_KEYS = {'specifier', 'deprecated', 'lockfileVersion', 'hasBin', 'optional', 'requiresBuild',
                   'cpu', 'os', 'libc', 'engines', 'bundledDependencies'}


def lock_adds_outside_code(base, head, path):
    """True when a lockfile introduces a link outside the repo or an added
    line could point at a different package or a source outside the registry.

    YAML can spell one value many ways (quotes, tabs, block scalars, flow
    maps, values on the next line), and pnpm reads them all. So an added line
    passes only in a shape pnpm writes: a key that opens a map or has `{}`,
    a list item, `---`, `resolution: {integrity: sha512-...}`, true or false,
    a plain version, a version range, a `link:` compared between base and
    head, or a key in FREE_VALUE_KEYS.
    Anything else stops."""
    if path.endswith('Cargo.lock'):
        return adds(r'^source = "(?!registry\+https://github\.com/rust-lang/crates\.io-index")', base, head, path)
    if path.endswith('package-lock.json'):
        return npm_lock_adds_outside_code(read_at(base, path), read_at(head, path))
    # Moving an importer changes the target even if its link line is unchanged.
    try:
        before = lockfile_outside_link_targets(path, read_at(base, path))
        after = lockfile_outside_link_targets(path, read_at(head, path))
    except ValueError:
        return True
    if after - before:
        return True

    diff = subprocess.check_output(['git', '--literal-pathspecs', 'diff', base, head, '--', path])
    # Git ends lines at LF only. Read bytes so a carriage return cannot start a
    # line that git did not mark as added.
    for line in diff.decode('utf-8', 'replace').split('\n'):
        if not line.startswith('+') or line.startswith('+++'):
            continue
        text = line[1:]
        if re.search(r'[^\t\x20-\x7e]|["\\&!%]|\*\w|^\s*\?|patchedDependencies|pnpmfileChecksum', text):
            return True
        if 'resolution' in text and not re.fullmatch(r'\s*resolution: \{integrity: sha512-[A-Za-z0-9+/=]+\}', text):
            return True
        if not text.strip() or text == '---' or re.fullmatch(rf' *{LOCK_KEY}:( \{{\}})?', text) or re.fullmatch(rf' *- {LOCK_KEY}', text):
            continue
        # An override for a range of versions: `ws@>=8.0.0 <8.23.0: ^8.23.0`.
        override = re.fullmatch(r"  '?[\w@/.-]+@[\w.^~<>=|* +-]+'?: (\S.*)", text)
        if override and version_range(override[1]):
            continue
        entry = re.fullmatch(rf' *({LOCK_KEY}): (\S.*)', text)
        if not entry:
            return True
        key, value = entry.group(1).strip("'"), entry.group(2)
        if key in FREE_VALUE_KEYS | {'resolution'} or value in ('true', 'false') or plain_version(value) or version_range(value):
            continue
        if re.fullmatch(LOCK_LINK, value):
            continue
        return True
    return False


def npm_lock_adds_outside_code(before, after):
    """True unless each new or changed entry is the npm registry's own file for the
    package it is named after."""
    if not after:
        return False
    try:
        old, new = json.loads(before or '{}').get('packages', {}), json.loads(after)
    except ValueError:
        return True
    if new.get('lockfileVersion') != 3:
        return True
    return any(
        not str(entry.get('resolved')).startswith(f"https://registry.npmjs.org/{key.rpartition('node_modules/')[2]}/-/")
        or not str(entry.get('integrity')).startswith('sha512-')
        for key, entry in new.get('packages', {}).items() if key and entry != old.get(key))


def installers(text):
    """Fields that pick or patch the code an install runs: the package manager,
    a runtime to download, and patched dependencies. A new version of the same
    package manager is an update."""
    data = json.loads(text) if text else {}
    pnpm, engines = data.get('pnpm'), data.get('engines')
    manager = re.sub(r'@\d[\w.-]*(\+sha\d+\.[0-9a-f]+)?$', '', str(data.get('packageManager')))
    return [manager, data.get('devEngines'), engines.get('runtime') if isinstance(engines, dict) else None,
            pnpm.get('patchedDependencies') if isinstance(pnpm, dict) else None]


def dependencies(path, text):
    if not text:
        return {}
    if path.endswith('.json'):
        data = json.loads(text)
        result = {f'{section}/{k}': str(v) for section in ['dependencies', 'devDependencies', 'peerDependencies', 'optionalDependencies'] for k, v in data.get(section, {}).items()}
        # Overrides and resolutions replace a package anywhere in the tree,
        # including with another name, a tarball or a git source.
        # npm writes `"foo": "1"` and `"foo": {".": "1"}` for the same override.
        def flatten(node, prefix):
            for key, value in node.items():
                if isinstance(value, dict):
                    flatten(value, f'{prefix}/{key}')
                else:
                    result[prefix if key == '.' else f'{prefix}/{key}'] = str(value)
        pnpm = data.get('pnpm')
        for prefix, node in [('overrides', data.get('overrides')), ('resolutions', data.get('resolutions')), ('pnpm/overrides', pnpm.get('overrides') if isinstance(pnpm, dict) else None)]:
            if isinstance(node, dict):
                flatten(node, prefix)
        return result
    data = tomllib.loads(text)
    result = {}
    def walk(node, prefix=''):
        for key, value in node.items():
            # [patch] and [replace] swap the code behind a crate name.
            if (key.endswith('dependencies') or prefix == 'patch/' or prefix + key == 'replace') and isinstance(value, dict):
                for name, spec in value.items():
                    result[f'{prefix}{key}/{name}'] = spec
            elif isinstance(value, dict):
                walk(value, prefix + key + '/')
    walk(data)
    return result


def source(spec):
    """Where a dependency comes from. None is the default registry."""
    if isinstance(spec, dict):
        return {k: spec[k] for k in ['git', 'path', 'registry', 'package', 'branch', 'tag', 'rev'] if k in spec} or None
    spec = str(spec)
    if spec.startswith('npm:'):
        # npm:name@version: the source is the name, not the version.
        name, _, _ = spec[4:].rpartition('@')
        return 'npm:' + (name or spec[4:])
    # `$name` reuses another dependency's spec, so a new reference can be a new source.
    return spec if ':' in spec or '/' in spec or spec.startswith('$') else None


def version(path, text):
    if not text:
        return None
    data = json.loads(text) if path.endswith('.json') else tomllib.loads(text)
    if path.endswith('.json'):
        return data.get('version')
    return [data.get('package', {}).get('version'), data.get('workspace', {}).get('package', {}).get('version')]


def capture_contract(spec):
    env = os.environ | spec.get('env', {})
    if spec['kind'] == 'files':
        return {p.as_posix(): json.loads(p.read_text()) for p in sorted(Path('.').glob(spec['glob']))}
    if spec['kind'] == 'cli':
        result, pending = {}, [[]] + spec.get('extra_commands', [])
        while pending:
            command = pending.pop(0)
            key = ' '.join(command) or '<root>'
            if key in result:
                continue
            text = run(*spec['command'], *command, '--help', env=env)
            result[key] = text
            # Commands stand between the usage and the options, in one or more groups.
            listed = re.split(r'(?m)^Options:', text)[0].split('Usage:')[-1]
            names = re.findall(r'(?m)^  ([a-z][a-z0-9-]*)(?: |$)', listed)
            pending.extend(command + [name] for name in names if name != 'help')
        return result
    if spec['kind'] == 'mcp':
        requests = [dict(jsonrpc='2.0', id=1, method='initialize', params={'protocolVersion': '2024-11-05', 'capabilities': {}, 'clientInfo': {'name': 'gate', 'version': '1'}}), dict(jsonrpc='2.0', method='notifications/initialized'), dict(jsonrpc='2.0', id=2, method='tools/list', params={})]
        proc = subprocess.Popen(spec['command'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
        try:
            output, errors = proc.communicate('\n'.join(json.dumps(r) for r in requests) + '\n', timeout=30)
            for line in output.splitlines():
                reply = json.loads(line)
                if reply.get('id') == 2 and 'result' in reply:
                    if reply['result'].get('nextCursor'):
                        raise ValueError('Paginated MCP contracts need a full export command')
                    return sorted([{'name': t['name'], 'inputSchema': t['inputSchema']} for t in reply['result']['tools']], key=lambda t: t['name'])
            raise ValueError('MCP tools/list failed: ' + errors[:300])
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    raise ValueError('Unknown contract kind')


def snapshots(cfg, update=False, prepare=False):
    if prepare:
        import platform
        for command in cfg.get('prepare_' + platform.system().lower(), []):
            subprocess.run(command, check=True)
    for spec in cfg.get('contracts', []):
        actual = json.dumps(capture_contract(spec), indent=2, sort_keys=True) + '\n'
        path = Path(spec['snapshot'])
        if update:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(actual)
        elif not path.exists() or path.read_text() != actual:
            raise ValueError(f'Stale contract: {path}. Run gate snapshots --update and review the diff.')


def state_path():
    branch = git('symbolic-ref', '--short', 'HEAD')
    path = Path(git('rev-parse', '--git-path', 'gate')) / (hashlib.sha256(branch.encode()).hexdigest() + '.json')
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest='command', required=True)
    risk = sub.add_parser('risk')
    risk.add_argument('--base', default=None)
    risk.add_argument('--head', default='HEAD')
    risk.add_argument('--json', action='store_true')
    risk.add_argument('--raise', dest='raise_to', choices=TIERS)
    risk.add_argument('--reason')
    snap = sub.add_parser('snapshots')
    snap.add_argument('--update', action='store_true')
    snap.add_argument('--prepare', action='store_true')
    from proof import arguments, docs_only, start, review
    arguments(sub)
    metric = sub.add_parser('metrics')
    metric.add_argument('--since', required=True)
    metric.add_argument('--until', default=date.today().isoformat())
    metric.add_argument('--last', type=int)
    args = parser.parse_args()
    os.chdir(git('rev-parse', '--show-toplevel'))
    cfg = config()
    if args.command == 'risk':
        # The rules come from the trusted base as it is now, so a rule added
        # after the branch started still applies. The merge base only decides
        # which files changed.
        base = args.base or cfg['base']
        policy = read_at(base, '.gate/config.toml')
        merge_base = git('merge-base', base, args.head)
        result = classify(tomllib.loads(policy) if policy else cfg, merge_base, args.head, args.raise_to, args.reason)
        print(json.dumps(result, indent=2) if args.json else result['tier'] + '\n' + '\n'.join(f"- {r['rule']}: {r.get('reason', ', '.join(r.get('files', [])))}" for r in result['reasons'])
              + ''.join(f"\nNeeds you: {n['ask']}\n  Why: {n['why']}" for n in result['needs_you']))
    elif args.command == 'snapshots':
        snapshots(cfg, args.update, args.prepare)
    elif args.command == 'start':
        start(args, cfg)
    elif args.command == 'review-status':
        review(args, cfg)
    elif args.command == 'docs-only':
        docs_only(cfg)
    elif args.command == 'metrics':
        from metrics import metrics
        metrics(args, cfg)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f'gate: {error}', file=sys.stderr)
        sys.exit(1)
