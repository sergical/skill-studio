import json
import re
from pathlib import Path
import subprocess
import unittest

import gate
from git_fixture import GitRepoFixture


CUSTOM_PATHS = r'\\|(?<![A-Za-z])(pnpmfile|globalPnpmfile|patchesDir|patchedDependencies|include|configDependencies)(?![A-Za-z])'


class GateTests(GitRepoFixture, unittest.TestCase):
    def risk(self, **kwargs):
        return gate.classify(self.cfg, self.base, **kwargs)

    def test_contract_and_deleted_contract_stop(self):
        self.write('contracts/api.json', '{}')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'stop')
        self.base = self.git('rev-parse', 'HEAD')
        Path('contracts/api.json').unlink()
        self.commit()
        self.assertEqual(self.risk()['tier'], 'stop')

    def test_code_is_ship_and_raise_cannot_lower(self):
        self.write('code.txt', 'after')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'ship')
        self.assertEqual(self.risk(raise_to='show', reason='file writes')['tier'], 'show')
        self.write('contracts/api.json', '{}')
        self.commit()
        with self.assertRaises(ValueError):
            self.risk(raise_to='ship', reason='skip')
        with self.assertRaises(ValueError):
            self.risk(raise_to='stop')

    def test_only_a_package_no_lockfile_holds_waits_for_the_owner(self):
        self.cfg['dependency_files'] = ['**/package.json', 'package.json', '**/Cargo.toml', 'Cargo.toml']
        self.cfg['lock_files'] = ['pnpm-lock.yaml', 'Cargo.lock', 'cli/package-lock.json']
        self.write('pnpm-lock.yaml', "packages:\n\n  used@1.0.0:\n    resolution: {integrity: sha512-a}\n\n  react@1.0.0:\n    resolution: {integrity: sha512-a}\n\n  '@s/used@1.0.0':\n    resolution: {integrity: sha512-a}\n")
        self.write('cli/package-lock.json', json.dumps({'packages': {'node_modules/dir': {'resolved': 'https://registry.npmjs.org/@n/nested/-/nested-1.0.0.tgz'}}}, indent=2))
        self.write('Cargo.lock', '[[package]]\nname = "ours"\nversion = "1.0.0"\n\n[[package]]\nname = "crate-used"\nversion = "1.0.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n')
        self.write('package.json', '{"dependencies":{"old":"^1.0.0","gone":"1"}}')
        self.write('crates/a/Cargo.toml', '[dependencies]\nold = "1"\n')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        npm = lambda **deps: ('package.json', json.dumps({'dependencies': {'old': '^1.0.0', **deps}}))
        cargo = lambda line: ('crates/a/Cargo.toml', f'[dependencies]\nold = "1"\n{line}\n')
        cases = {
            'show': [npm(old='^9.0.0'), npm(used='1'), npm(**{'@s/used': '2'}), npm(**{'@n/nested': '1'}), npm(alias='npm:used@2'), npm(lib='workspace:*'),
                     cargo('crate-used = "2"'), cargo('x = { package = "crate-used", version = "1" }'), cargo('ours = { path = "../ours" }'), cargo('any = { workspace = true }')],
            # A crate and an npm package with the same name are different code.
            'stop': [npm(new='1'), npm(alias='npm:new@1'), npm(used='github:someone/used'), npm(**{'crate-used': '1'}),
                     npm(**{'@dependencies/react': '1'}), npm(dir='1'),
                     cargo('new = "1"'), cargo('used = "1"'), cargo('ours = "1"'), cargo('x = { package = "new", version = "1" }'),
                     cargo('out = { path = "../../../out" }'), cargo('[patch.crates-io]\nold = { git = "https://example.invalid/old" }')],
        }
        for tier, changes in cases.items():
            for path, text in changes:
                with self.subTest(text):
                    self.git('reset', '-q', '--hard', self.base)
                    self.write(path, text)
                    self.commit()
                    self.assertEqual(self.risk()['tier'], tier)

    def test_snapshot_staleness(self):
        self.write('contracts/api.json', '{}')
        self.commit()
        cfg = {'contracts': [{'kind': 'files', 'glob': 'contracts/*.json', 'snapshot': 'snapshot.json'}]}
        gate.snapshots(cfg, True)
        gate.snapshots(cfg)
        self.write('contracts/api.json', '{"new":true}')
        with self.assertRaisesRegex(ValueError, 'Stale contract'):
            gate.snapshots(cfg)
        self.write('contracts/new.json', '{"generated":true}')
        Path('contracts/api.json').unlink()
        gate.snapshots(cfg, True)
        self.assertEqual(json.loads(Path('snapshot.json').read_text()), {'contracts/new.json': {'generated': True}})

    def test_a_version_number_change_stops(self):
        self.write('package.json', '{"version":"1.0.0"}')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('package.json', '{"version":"2.0.0"}')
        self.commit()
        self.assertEqual([r['rule'] for r in self.risk()['needs_you']], ['version'])

    def test_a_config_edit_stops_only_when_less_waits_for_the_owner(self):
        rule = '[[rules]]\nid = "release"\ntier = "stop"\npaths = ["release.yml"]\n'
        for old, new, tier in [
            (rule, rule + '[[rules]]\nid = "docs"\ntier = "show"\npaths = ["docs/**"]\n', 'ship'),
            (rule, rule.replace('["release.yml"]', '["release.yml", "more.yml"]'), 'ship'),
            (rule, 'rules = []\n', 'stop'),
            (rule, rule.replace('release.yml', 'other.yml'), 'stop'),
            (rule, 'told = ["release"]\n' + rule, 'stop'),
            ('version_files = ["package.json"]\n', 'version_files = []\n', 'stop'),
            (rule, 'not toml [', 'stop'),
        ]:
            with self.subTest(new=new):
                self.assertEqual(gate.shortens_owner_list(old, new), tier == 'stop')
        self.write('.gate/config.toml', rule)
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('.gate/config.toml', 'rules = []')
        self.commit()
        self.assertEqual(gate.classify({'rules': []}, self.base)['tier'], 'stop')

    def test_a_told_rule_merges_and_is_named_for_the_label(self):
        cfg = {'told': ['gate-policy'], 'rules': [{'id': 'gate-policy', 'tier': 'stop', 'paths': ['deny.toml']}, {'id': 'release', 'tier': 'stop', 'paths': ['release.yml']}]}
        self.write('deny.toml', 'x = 1')
        self.commit()
        result = gate.classify(cfg, self.base)
        self.assertEqual((result['tier'], result['told'], result['needs_you']), ('show', ['gate-policy'], []))
        self.write('release.yml', 'on: push')
        self.commit()
        result = gate.classify(cfg, self.base)
        self.assertEqual((result['tier'], result['told'], [n['rule'] for n in result['needs_you']]), ('stop', ['gate-policy'], ['release']))

    def test_overrides_that_swap_a_package_stop(self):
        self.write('package.json', '{"pnpm":{"overrides":{"a":"1.0.0"}},"overrides":{"b":{"c":"1.0.0"}}}')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('package.json', '{"pnpm":{"overrides":{"a":"1.0.1"}},"overrides":{"b":{"c":"1.0.1"}}}')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'show')
        for doc in [{'pnpm': {'overrides': {'a': 'npm:evil@1.0.0'}}, 'overrides': {'b': {'c': '1.0.1'}}},
                    {'pnpm': {'overrides': {'a': '1.0.1'}}, 'overrides': {'b': {'c': 'github:someone/c'}}}]:
            self.write('package.json', json.dumps(doc))
            self.commit()
            self.assertEqual(self.risk()['tier'], 'stop', doc)

    def test_override_edge_cases(self):
        def tier(before, after):
            self.write('package.json', json.dumps(before))
            self.commit()
            self.base = self.git('rev-parse', 'HEAD')
            self.write('package.json', json.dumps(after))
            self.commit()
            return self.risk()['tier']
        deps = {'a': 'npm:x@1.0.0', 'b': 'github:someone/b'}
        self.assertEqual(tier({'dependencies': deps, 'overrides': {'f': '$a'}}, {'dependencies': deps, 'overrides': {'f': '$b'}}), 'stop')
        self.assertEqual(tier({'overrides': {'f': '1.0.0'}}, {'overrides': {'f': {'.': '1.0.1'}}}), 'show')
        self.assertEqual(tier({'pnpm': None}, {'pnpm': None, 'name': 'x'}), 'ship')
        self.assertEqual(tier({'pnpm': 'meta'}, {'pnpm': ['meta']}), 'ship')
        self.assertEqual(tier({'overrides': {'f': 'npm:other@1.0.0'}}, {}), 'stop')
        self.assertEqual(tier({'overrides': {'f': 'npm:other@1.0.0'}}, {'overrides': {'f': '1.0.0'}}), 'stop')
        self.assertEqual(tier({'dependencies': {'a': 'npm:other@1.0.0'}}, {'dependencies': {'a': 'npm:other@1.0.1'}}), 'show')
        self.assertEqual(tier({'dependencies': {'a': 'npm:@s/other@1.0.0'}}, {'dependencies': {'a': 'npm:@s/evil@1.0.0'}}), 'stop')
        self.assertEqual(tier({'dependencies': {'a': 'npm:x@1.0.0', 'b': 'github:someone/b', 'c': '1'}}, {'dependencies': {'c': '1'}}), 'show')
        self.cfg['dependency_files'] = ['Cargo.toml']
        self.write('Cargo.toml', '[dependencies]\nlocal = { path = "../local" }\nremote = { git = "https://example.invalid/r" }\n')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('Cargo.toml', '[dependencies]\n')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'show')

    def test_unusual_file_names_still_match_rules(self):
        self.write('contracts/a\\b.json', '{}')
        self.write('contracts/‮x.json', '{}')
        self.commit()
        files = self.risk()['needs_you'][0]['files']
        self.assertEqual(sorted(files), sorted(['contracts/a\\b.json', 'contracts/‮x.json']))

    def test_same_name_from_another_source_stops(self):
        self.write('package.json', '{"dependencies":{"ai":"^7.0.96"}}')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('package.json', '{"dependencies":{"ai":"^7.1.0"}}')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'show')
        for spec in ['npm:other-package@1.0.0', 'github:someone/ai', 'file:../ai']:
            self.write('package.json', json.dumps({'dependencies': {'ai': spec}}))
            self.commit()
            self.assertEqual(self.risk()['tier'], 'stop', spec)
        self.cfg['dependency_files'] = ['Cargo.toml']
        self.write('Cargo.toml', '[dependencies]\na = "1"\n')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('Cargo.toml', '[dependencies]\na = { version = "1", git = "https://example.invalid/a" }\n')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'stop')

    def test_cli_uses_the_current_base_rules_not_the_branch_start(self):
        self.write('.gate/config.toml', 'rules = []\n')
        self.commit()
        start = self.git('rev-parse', 'HEAD')
        self.git('checkout', '-qb', 'branch')
        self.write('secret.txt', 'changed')
        self.commit()
        self.git('checkout', '-q', start)
        self.git('checkout', '-qb', 'main2')
        self.write('.gate/config.toml', 'rules = [{ id = "secret", tier = "stop", paths = ["secret.txt"] }]\n')
        self.commit()
        self.git('checkout', '-q', 'branch')
        script = Path(gate.__file__).resolve()
        result = json.loads(subprocess.check_output(['python3', str(script), 'risk', '--base', 'main2', '--head', 'branch', '--json'], text=True))
        self.assertEqual(result['tier'], 'stop')

    def test_needs_you_names_the_decision_and_why(self):
        self.cfg['owner'] = {'contract': {'ask': 'Change the API?', 'why': 'Clients break.'}}
        self.write('contracts/a.json', '{}')
        self.write('contracts/b.json', '{}')
        self.write('package.json', '{"dependencies":{"a":"1.0.0"}}')
        self.commit()
        needs = {n['rule']: n for n in self.risk()['needs_you']}
        self.assertEqual(needs['contract'], {'rule': 'contract', 'ask': 'Change the API?', 'why': 'Clients break.', 'files': ['contracts/a.json', 'contracts/b.json']})
        self.assertIn('no complete [owner.dependencies] text', needs['dependencies']['why'])
        self.cfg['owner']['contract'] = {'ask': 'Change the API?', 'why': ' '}
        self.assertIn('no complete [owner.contract] text', self.risk()['needs_you'][0]['why'])
        self.assertEqual(self.risk(raise_to='stop', reason='Spends money')['needs_you'][-1]['ask'], 'Spends money')

    def render_gate_comment(self, **kwargs):
        jq = Path(gate.__file__).resolve().with_name('comment.jq')
        return subprocess.check_output(['jq', '-r', '--arg', 'marker', '<!-- m -->', '-f', str(jq)],
                                       input=json.dumps(self.risk(**kwargs)), text=True)

    def test_comment_says_the_decision_and_why_without_rule_names(self):
        self.cfg['owner'] = {'contract': {'ask': 'Change the API?', 'why': 'Clients break.'}}
        for i in range(12):
            self.write(f'contracts/{i:02}.json', '{}')
        self.write('contracts/(x)[y].json', '{}')
        self.commit()
        body = self.render_gate_comment(raise_to='stop', reason='Spends money')
        self.assertTrue(body.startswith('<!-- m -->\n## Needed from you and why\n\n**Decision:** Change the API?\n'
                                        '**Why you:** Clients break.\n**Change:** contracts\\/\\(x\\)\\[y\\]\\.json, contracts\\/00\\.json, '), body)
        self.assertIn(' and 3 more\n\n**Decision:** Spends money\n'
                      '**Why you:** An agent raised this PR to stop by hand.\n\nTell the agent yes or no.', body)
        self.assertNotIn('(x)[y]', body)

    def test_comment_shows_filename_controls_on_one_line(self):
        self.write('contracts/a\n\nFake approval\n\nb\r\t\x1b\u202e\u2028.json', '{}')
        self.commit()
        body = self.render_gate_comment()
        self.assertIn('**Change:** contracts\\/a??Fake approval??b?????\\.json\n\nTell the agent', body)

    def migrations(self):
        self.cfg['rules'].append({'id': 'database', 'paths': ['drizzle/**', 'drizzle.config.ts', 'schema.ts'], 'tier': 'stop'})
        self.cfg['additive_migrations'] = {'rule': 'database', 'dir': 'drizzle', 'journal': 'drizzle/meta/_journal.json', 'schema': ['schema.ts']}
        self.write('drizzle/0000_base.sql', 'CREATE TABLE "old" ("id" uuid PRIMARY KEY NOT NULL);')
        self.write('drizzle/meta/_journal.json', json.dumps({'entries': [{'idx': 0, 'tag': '0000_base', 'when': 100}]}))
        self.write('drizzle.config.ts', 'config')
        self.write('schema.ts', 'old')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')

    def migrate(self, sql, when=200, tag='0001_next'):
        self.git('reset', '-q', '--hard', self.base)
        self.write(f'drizzle/{tag}.sql', sql)
        self.write(f'drizzle/meta/{tag[:4]}_snapshot.json', '{}')
        entries = json.loads(Path('drizzle/meta/_journal.json').read_text())['entries']
        self.write('drizzle/meta/_journal.json', json.dumps({'entries': entries + [{'idx': len(entries), 'tag': tag, 'when': when}]}))
        self.write('schema.ts', 'new')

    def test_a_migration_that_only_adds_ships(self):
        self.migrations()
        for sql in [
            'CREATE TABLE "grids" (\n\t"id" uuid PRIMARY KEY NOT NULL,\n\t"old_id" uuid\n);\n--> statement-breakpoint\n'
            'ALTER TABLE "grids" ADD CONSTRAINT "grids_old_fk" FOREIGN KEY ("old_id") REFERENCES "public"."old"("id") ON DELETE cascade ON UPDATE no action;'
            '--> statement-breakpoint\nCREATE UNIQUE INDEX "grids_one" ON "grids" USING btree ("old_id") WHERE "grids"."old_id" is not null;',
            'ALTER TABLE "old" ADD COLUMN "note" text;',
            'ALTER TABLE "old" ADD COLUMN "count" integer DEFAULT 0 NOT NULL;',
            "ALTER TABLE \"old\" ADD COLUMN \"tags\" jsonb DEFAULT '[]'::jsonb NOT NULL;",
            "CREATE TABLE \"grids\" (\"sep\" text DEFAULT ';', \"dash\" text DEFAULT '--');",
        ]:
            with self.subTest(sql=sql):
                self.migrate(sql)
                self.commit()
                self.assertEqual((self.risk()['tier'], self.risk()['needs_you']), ('ship', []))

    def test_a_migration_that_can_change_or_lock_rows_stops(self):
        self.migrations()
        for sql in [
            'DROP TABLE "old";',
            'ALTER TABLE "old" RENAME COLUMN "id" TO "key";',
            'ALTER TABLE "old" ALTER COLUMN "id" TYPE text;',
            'ALTER TABLE "old" ADD COLUMN "name" text NOT NULL;',
            # PostgreSQL rejects NOT NULL with a null default on a table that has rows.
            'ALTER TABLE "old" ADD COLUMN "n" integer DEFAULT null NOT NULL;',
            'ALTER TABLE "old" ADD COLUMN "n" integer DEFAULT NULL NOT NULL;',
            'ALTER TABLE "old" ADD COLUMN "at" timestamp DEFAULT now();',
            'ALTER TABLE "old" ADD COLUMN "name" text, DROP COLUMN "id";',
            'ALTER TABLE "old" ADD COLUMN "new_id" uuid REFERENCES "public"."old"("id");',
            'CREATE INDEX "old_id" ON "old" USING btree ("id");',
            'CREATE TABLE "grids" ("id" uuid);--> statement-breakpoint\n'
            'ALTER TABLE "old" ADD CONSTRAINT "old_grid_fk" FOREIGN KEY ("id") REFERENCES "public"."grids"("id");',
            'CREATE TABLE "grids" ("id" uuid);--> statement-breakpoint\nUPDATE "old" SET "id" = null;',
            '-- nothing',
            # PostgreSQL reads these differently from a pattern match.
            "CREATE TABLE \"grids\" (\"a\" text DEFAULT ')--'); DROP TABLE \"old\";",
            'CREATE TABLE "grids" ("a" int /* ); DROP TABLE "old"; */);',
            'CREATE TABLE "grids" ("a" text DEFAULT $$x$$);',
            'ALTER TABLE "old" ADD COLUMN "n" integer NOT NULL -- DEFAULT 0',
            'ALTER TABLE "old" ADD COLUMN "n" serial;',
            'ALTER TABLE "other"."old" ADD COLUMN "note" text;',
            'CREATE TABLE IF NOT EXISTS "old" ("id" uuid);--> statement-breakpoint\nCREATE UNIQUE INDEX "u" ON "old" ("id");',
            'CREATE TABLE "grids" ("id" uuid) INHERITS ("old");',
            "ALTER TABLE \"old\" ADD COLUMN \"n\" text DEFAULT 'x'::text UNIQUE;",
            "ALTER TABLE \"old\" ADD COLUMN \"n\" text DEFAULT 'x'::counter;",
            'CREATE TABLE "grids" ("id" integer);-- --> statement-breakpoint DROP TABLE "old";',
            'CREATE TABLE "grids" ("id" integer);-- comment\rDROP TABLE "old";',
        ]:
            with self.subTest(sql=sql):
                self.migrate(sql)
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')

    def test_a_migration_stops_when_the_files_around_it_are_not_new_or_in_order(self):
        self.migrations()
        adds = 'ALTER TABLE "old" ADD COLUMN "note" text;'

        def journal(edit):
            data = json.loads(Path('drizzle/meta/_journal.json').read_text())
            edit(data['entries'])
            self.write('drizzle/meta/_journal.json', json.dumps(data))

        def second(when):
            self.write('drizzle/0002_more.sql', adds)
            journal(lambda e: e.append({'idx': 2, 'tag': '0002_more', 'when': when}))
        cases = {
            'two new entries run backwards': lambda: (self.migrate(adds, when=300), second(200)),
            'two new entries share a time': lambda: (self.migrate(adds, when=200), second(200)),
            'an old journal entry changed': lambda: (self.migrate(adds), journal(lambda e: e[0].update(when=1))),
            'runs before an older migration': lambda: self.migrate(adds, when=50),
            'journal tag names another file': lambda: (self.migrate(adds), self.write('drizzle/0001_other.sql', adds)),
            'old migration edited': lambda: (self.migrate(adds), self.write('drizzle/0000_base.sql', 'DROP TABLE "old";')),
            'drizzle config changed': lambda: (self.migrate(adds), self.write('drizzle.config.ts', 'other')),
            'schema without a migration': lambda: (self.git('reset', '-q', '--hard', self.base), self.write('schema.ts', 'new')),
        }
        for name, change in cases.items():
            with self.subTest(name):
                change()
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')

    def test_a_change_to_what_an_install_runs_stops(self):
        manifest = {'packageManager': 'pnpm@12.18.0', 'devEngines': {'packageManager': {'name': 'pnpm'}},
                    'engines': {'node': '24'}, 'pnpm': {'patchedDependencies': {'left-pad@1.0.0': 'patches/a.patch'}}}
        self.write('package.json', json.dumps(manifest))
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        changes = {
            'package manager': lambda m: m.update(packageManager='yarn@4.0.0'),
            'package manager from a URL': lambda m: m.update(packageManager='pnpm@https://example.invalid/pnpm.tgz'),
            'dev engines': lambda m: m['devEngines'].update(runtime={'name': 'node', 'onFail': 'download'}),
            'runtime': lambda m: m['engines'].update(runtime={'name': 'node'}),
            'patch added': lambda m: m['pnpm']['patchedDependencies'].update({'is-odd@1.0.0': 'patches/b.patch'}),
            'patch removed': lambda m: m['pnpm'].pop('patchedDependencies'),
            'patch replaced': lambda m: m['pnpm']['patchedDependencies'].update({'left-pad@1.0.0': 'patches/b.patch'}),
        }
        for name, change in changes.items():
            with self.subTest(name):
                self.git('reset', '-q', '--hard', self.base)
                edited = json.loads(json.dumps(manifest))
                change(edited)
                self.write('package.json', json.dumps(edited))
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')

    def test_the_repo_config_stops_pnpm_files_wherever_they_are(self):
        import tomllib
        root = Path(__file__).resolve().parents[2]
        self.cfg = tomllib.loads((root / '.gate/config.toml').read_text())
        # This test checks which files a rule matches. `told` only changes what a match does.
        self.cfg.pop('told', None)
        for path in ['.pnpmfile.cjs', '.pnpmfile.mjs', 'apps/web/.pnpmfile.mjs', 'patches/a.patch', 'vendor/a.patch',
                     'pnpm-workspace.yaml', 'apps/web/pnpm-workspace.yaml', '.npmrc', 'package.yaml', 'apps/web/package.json5',
                     'package-lock.json', 'npm-shrinkwrap.json', 'yarn.lock', 'bun.lock']:
            with self.subTest(path):
                self.git('reset', '-q', '--hard', self.base)
                self.write(path, 'x')
                self.commit()
                self.assertIn('dependencies', [h['rule'] for h in self.risk()['reasons'] if h['tier'] == 'stop'])

    def test_pnpm_reads_no_hook_patch_or_config_from_a_path_the_rules_miss(self):
        # pnpm can load these from any path the workspace file names. Name one,
        # and add that path to the dependencies rule in .gate/config.toml.
        workspace = Path(__file__).resolve().parents[2] / 'pnpm-workspace.yaml'
        text = workspace.read_text() if workspace.exists() else ''
        self.assertIsNone(re.search(CUSTOM_PATHS, text))
        for named in ['pnpmfile: hooks.mjs', '"pnpmfile": hooks.mjs', "  'patchesDir': fixes", 'patchedDependencies:', 'include: [a.yaml]',
                      '{"patchedDependencies": {"a@1.0.0": "fixes/a.diff"}}', '"pnpm\\x66ile": a.mjs']:
            self.assertRegex(named, CUSTOM_PATHS)

    def test_a_lockfile_entry_from_outside_the_registry_stops(self):
        self.cfg['lock_files'] = ['pnpm-lock.yaml']
        self.write('pnpm-lock.yaml', '  left-pad@1.0.0:\n    resolution: {integrity: sha512-a}\n')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        self.write('pnpm-lock.yaml', '  left-pad@1.0.0:\n    resolution: {integrity: sha512-b}\n')
        self.commit()
        self.assertEqual(self.risk()['tier'], 'show')
        for entry in ['{tarball: https://example.invalid/a.tgz}', '{type: git, repo: https://example.invalid/a, commit: abc}', '{directory: ../a}',
                      '{"tarball": https://example.invalid/a.tgz}', "{'tarball': https://example.invalid/a.tgz}",
                      '{"t\\x61rball": https://example.invalid/a.tgz}', '\n      tarball: https://example.invalid/a.tgz',
                      '{integrity: sha512-a, tarball: https://example.invalid/a.tgz}', '*registry', '!!map {tarball: x}']:
            with self.subTest(entry):
                self.write('pnpm-lock.yaml', f'  left-pad@1.0.0:\n    resolution: {entry}\n')
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')
        for lock in ['  left-pad@1.0.0:\n    "res\\x6flution": {tarball: https://example.invalid/a.tgz}\n',
                     'patchedDependencies:\n  left-pad@1.0.0: patches/a.patch\n',
                     "  left-pad@1.0.0:\n    resolution: {integrity: sha512-c}\r      'tarball': https://example.invalid/a.tgz\n",
                     '  left-pad@1.0.0:\n    resolution: {integrity: sha512-d}\u2028tarball: x\n']:
            with self.subTest(lock):
                self.write('pnpm-lock.yaml', lock)
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')

    def test_a_lockfile_importer_that_points_outside_the_registry_or_repo_stops(self):
        self.cfg['lock_files'] = ['pnpm-lock.yaml']
        def lock(version, importer='.'):
            return (f'importers:\n  {importer}:\n    dependencies:\n      left-pad:\n'
                    f'        specifier: 1.3.0\n        version: {version}\n')
        self.write('pnpm-lock.yaml', lock('1.2.0'))
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        for version, importer, tier in [('1.3.0', '.', 'show'), ('1.3.0(react@18.2.0)', '.', 'show'),
                                        ('link:packages/lib', '.', 'show'), ('link:../../packages/lib', 'apps/desktop', 'show'),
                                        ('link:../outside', '.', 'stop'), ('link:../../../outside', 'apps/desktop', 'stop'),
                                        ('link:/tmp/outside', '.', 'stop'), ('file:../outside', '.', 'stop'),
                                        ('evil@1.3.0', '.', 'stop'), ('https://example.invalid/a.tgz', '.', 'stop')]:
            with self.subTest(version=version, importer=importer):
                self.write('pnpm-lock.yaml', lock(version, importer))
                self.commit()
                self.assertEqual(self.risk()['tier'], tier)
        # YAML can spell the same value many ways; pnpm accepts each of these.
        for entry in ["      left-pad:\n        specifier: 1.3.0\n        version: 'link:../outside'\n",
                      '      left-pad:\n        specifier: 1.3.0\n        version:\tlink:../outside\n',
                      '      left-pad:\n        specifier: 1.3.0\n        version: >-\n          link:../outside\n',
                      '      left-pad:\n        specifier: 1.3.0\n        version:\n          link:../outside\n',
                      "      left-pad: {specifier: 1.3.0, version: 'link:../outside'}\n"]:
            with self.subTest(entry=entry):
                self.write('pnpm-lock.yaml', 'importers:\n  .:\n    dependencies:\n' + entry)
                self.commit()
                self.assertEqual(self.risk()['tier'], 'stop')

    def test_lockfile_importer_changes_recheck_unchanged_links(self):
        self.cfg['lock_files'] = ['pnpm-lock.yaml']
        lock = ('importers:\n  apps/desktop:\n    dependencies:\n      lib:\n'
                '        specifier: workspace:*\n        version: link:../../packages/lib\n')
        self.write('pnpm-lock.yaml', lock)
        self.commit()
        self.base = self.git('rev-parse', 'HEAD')
        for importer, tier in [('  apps/web:\n', 'show'), ('  .:\n', 'stop'), ('', 'stop')]:
            with self.subTest(importer=importer):
                self.write('pnpm-lock.yaml', lock.replace('  apps/desktop:\n', importer))
                self.commit()
                risk = self.risk()
                self.assertEqual(risk['tier'], tier)
                if tier == 'stop':
                    self.assertIn({'rule': 'dependencies', 'tier': 'stop', 'files': ['pnpm-lock.yaml']},
                                  risk['reasons'])

    def check_repo_config(self, cases):
        import tomllib
        self.cfg = tomllib.loads((Path(__file__).resolve().parents[2] / '.gate/config.toml').read_text())
        # This test checks which files a rule matches. `told` only changes what a match does.
        self.cfg.pop('told', None)
        for tier, path, before, after in cases:
            with self.subTest(path=path, after=after):
                for text in (before, after):
                    self.write(path, text)
                    self.git('add', '.')
                    self.git('commit', '-qm', 'fixture', '--allow-empty')
                self.assertEqual(gate.classify(self.cfg, 'HEAD~1')['tier'], tier)

    def test_a_workflow_edit_waits_only_when_it_gains_power_or_outside_code(self):
        rust, release = '.github/workflows/rust.yml', '.github/workflows/release.yml'
        job = 'permissions:\n  contents: read\n  statuses: none\njobs:\n  a:\n    steps:\n      - uses: actions/checkout@aaa\n'
        scoped = job + '  b:\n    permissions:\n      contents: write\n'
        self.check_repo_config([
            ('stop', release, job, job + '      - run: x\n'),
            ('stop', '.github/workflows/gate.yml', job, job + '      - run: x\n'),
            ('show', rust, job, job + '      - run: cargo test\n'),
            ('show', rust, job, job.replace('@aaa', '@bbb')),
            ('stop', rust, scoped, job.replace('contents: read', 'contents: write')),
            ('show', rust, job, job.replace('statuses: none', 'statuses: read\n  # not contents: write')),
            ('show', rust, job, job + '        env:\n          T: ${{ secrets.GITHUB_TOKEN }}\n'),
            ('stop', rust, job, job + '        env:\n          T: ${{ secrets.CLOUDFLARE_API_TOKEN }}\n'),
            ('stop', rust, job, job.replace('contents: read', 'contents: write')),
            ('stop', rust, job, job.replace('\n  contents: read\n  statuses: none', ' {issues: write, contents: write}')),
            ('stop', rust, job, job.replace('\n  contents: read\n  statuses: none', ' {\n    contents: write, # publish docs\n    issues: write\n  }')),
            ('show', rust, job, job.replace('contents: read', 'contents: read # no contents: write needed') + '      - name: write step summary\n'),
            ('stop', rust, job, 'on: pull_request_target\n' + job),
            ('stop', rust, job, job + '      - uses: someone/new-action@aaa\n'),
            ('stop', rust, job, job + '      - uses: actions/setup-python@aaa\n'),
        ])

    def test_other_files_wait_only_for_what_is_the_owners(self):
        conf = 'apps/desktop/src-tauri/tauri.conf.json'
        app = lambda width=1, macos='13.0', **updater: json.dumps({'app': {'width': width}, 'bundle': {'macOS': macos}, 'plugins': {'updater': updater}})
        lock = lambda url: json.dumps({'lockfileVersion': 3, 'packages': {'': {}, 'node_modules/tar': {'resolved': url, 'integrity': 'sha512-a'}}})
        workspace = 'packages:\n  - "apps/*"\nallowBuilds:\n  bun: true\nminimumReleaseAgeExclude:\n  - vite@8.0.0\noverrides:\n  sharp: 0.35.5\n'
        crate = '[[package]]\nname = "a"\nversion = "1.0.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n'
        self.check_repo_config([
            ('show', 'packages/npm/skill-studio/README.md', 'a', 'b'),
            ('stop', 'packages/npm/skill-studio/bin/skill-studio.js', 'a', 'b'),
            ('show', 'scripts/release/README.md', 'a', 'b'),
            ('stop', 'scripts/release/wait-for-npm.sh', 'a', 'b'),
            ('ship', 'scripts/release/check-versions.test.sh', 'a', 'b'),
            ('stop', 'apps/server/package.json', '{\n"scripts": {\n"deploy": "a"}}', '{\n"scripts": {\n"worker:deploy": "b"}}'),
            ('ship', 'packages/npm/skill-studio/bin/skill-studio.test.cjs', 'a', 'b'),
            ('show', 'package.json', '{"scripts":{"test":"a"}}', '{"scripts":{"test":"b"}}'),
            ('ship', 'package.json', '{"packageManager":"pnpm@12.28.0"}', '{"packageManager":"pnpm@12.30.1"}'),
            ('ship', conf, app(pubkey='a'), app(pubkey='a', width=2)),
            ('stop', conf, app(pubkey='a'), app(pubkey='b')),
            ('stop', conf, app(pubkey='a'), app()),
            ('stop', conf, app(), app(macos='14.0')),
            ('show', 'cli/package-lock.json', '{}', lock('https://registry.npmjs.org/tar/-/tar-7.0.0.tgz')),
            ('stop', 'cli/package-lock.json', '{}', lock('https://registry.npmjs.org/other/-/other-7.0.0.tgz')),
            ('show', 'Cargo.lock', crate, crate.replace('1.0.0', '1.0.1')),
            ('stop', 'Cargo.lock', crate, crate.replace('registry+https://github.com/rust-lang/crates.io-index', 'git+https://example.invalid/a')),
            ('show', 'pnpm-workspace.yaml', workspace, workspace + '  "semver@>=7.0.0 <7.8.6": 7.8.6\n'),
            ('show', 'pnpm-workspace.yaml', workspace, workspace.replace('vite@8.0.0', 'vite@8.0.1')),
            ('show', 'pnpm-lock.yaml', 'overrides:\n  sharp: 0.35.5\n', 'overrides:\n  sharp: 0.35.5\n  semver@>=7.0.0 <7.8.6: ^7.8.6\n'),
            ('show', 'pnpm-workspace.yaml', workspace, workspace.replace('0.35.5', '"0.35.6" # keep pinned')),
            ('stop', 'pnpm-workspace.yaml', workspace, workspace.replace('vite@8.0.0', '"*"')),
            ('stop', 'pnpm-workspace.yaml', workspace, workspace.replace('bun: true', 'bun: true\n  other: true')),
            ('stop', 'pnpm-workspace.yaml', workspace, workspace + '  tar: npm:other@1.0.0\n'),
            ('stop', 'pnpm-workspace.yaml', workspace, workspace + 'registry: https://example.invalid\n'),
        ])

    def test_the_repo_config_tells_or_waits_as_agents_md_says(self):
        import tomllib
        self.cfg = tomllib.loads((Path(__file__).resolve().parents[2] / '.gate/config.toml').read_text())
        for path, tier, told, needs in [
            ('deny.toml', 'show', ['check-rules'], []),
            ('apps/server/wrangler.jsonc', 'show', ['deploy-settings'], []),
            ('scripts/gate/gate.py', 'stop', ['check-rules'], ['gate-policy']),
            ('.github/workflows/deploy-server.yml', 'stop', [], ['deploy-secrets']),
            ('packages/marketing/src/docs/content/privacy.md', 'stop', [], ['privacy']),
        ]:
            with self.subTest(path=path):
                self.base = self.git('rev-parse', 'HEAD')
                self.write(path, 'changed')
                self.commit()
                result = self.risk()
                self.assertEqual((result['tier'], result['told'], [n['rule'] for n in result['needs_you']]), (tier, told, needs))

    def test_every_stop_rule_in_the_repo_config_has_owner_text(self):
        import tomllib
        cfg = tomllib.loads((Path(__file__).resolve().parents[2] / '.gate/config.toml').read_text())
        rules = {r['id'] for r in cfg['rules'] if r['tier'] == 'stop'} | {'dependencies', 'policy-change'}
        if cfg.get('version_files'):
            rules.add('version')
        for rule in rules - set(cfg.get('told', [])):
            self.assertTrue(cfg['owner'][rule]['ask'] and cfg['owner'][rule]['why'], rule)

    def test_intent_is_untracked_and_branch_specific(self):
        first = gate.state_path()
        first.write_text('{}')
        self.assertEqual(self.git('status', '--porcelain'), '')
        self.git('checkout', '-qb', 'other')
        self.assertNotEqual(first, gate.state_path())


if __name__ == '__main__':
    unittest.main()
