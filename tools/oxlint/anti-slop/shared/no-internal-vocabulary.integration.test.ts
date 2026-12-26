import { describe, expect, it } from "vitest";

import { lintAntiSlopFixture } from "./lint-fixture.ts";

function internalVocabularyDiagnostics(source: string): number {
	return lintAntiSlopFixture(source, ["no-internal-vocabulary"], "fixture.tsx").length;
}

describe("anti-slop no-internal-vocabulary", () => {
	it("flags developer words in Error messages, toast text, and JSX text", () => {
		expect(
			internalVocabularyDiagnostics(`
				export function show(addToast: (toast: object) => void) {
					const failure = new Error("No unambiguous mutable deployment here");
					addToast({ type: "error", title: "Lifecycle owner missing", message: \`Harness \${failure}\` });
					return <p>Manage each deployment in Locations.</p>;
				}
			`),
		).toBe(4);
	});

	it("allows plain words and ignores identifiers, props, and unrelated strings", () => {
		expect(
			internalVocabularyDiagnostics(`
				export function show(addToast: (toast: object) => void, deployment: string) {
					const note = "deployment in a variable string is not user text";
					addToast({ type: "error", title: "Couldn't remove", message: "Remove each copy in Locations." });
					return <p data-harness={deployment}>{note} Copies stay put.</p>;
				}
				export const failure = new Error("Remove each copy from Locations.");
			`),
		).toBe(0);
	});

	it("ignores identifier-like codes with no spaces, even in user-text positions", () => {
		expect(
			internalVocabularyDiagnostics(`
				export const reasonLabel = "harness-unsupported";
				export const step = { message: "materialize_skill_root", title: "dep:v1/global/harness" };
				export function show() {
					return <Panel label="harness-unsupported" />;
				}
			`),
		).toBe(0);
	});

	it("reports one-word text that ends in punctuation and skips real codes, or \"Harness:\" slips through as an identifier", () => {
		expect(
			internalVocabularyDiagnostics(`
				export function show() {
					return <p>Harness:</p>;
				}
			`),
		).toBe(1);
		expect(
			internalVocabularyDiagnostics(`
				export const reasonLabel = "skill-name";
				export const stepText = "a.b";
			`),
		).toBe(0);
	});

	it("flags developer words in user-text props, JSX children, object keys, and text-returning functions", () => {
		expect(
			internalVocabularyDiagnostics(`
				export function show(flag: boolean, name: string) {
					const items = [{ label: "Split into harness folders", action: 1 }];
					const palette = { "title": "Open deployment", tooltipText: \`Canonical \${name}\` };
					return (
						<section aria-label="Filter by harness" emptyMessage="No deployment">
							<Panel label={flag ? "Harness" : "Copy"} />
							<p>{flag ? "All harnesses" : name}</p>
							<p>{flag && "Mutable copy"}</p>
						</section>
					);
				}
				function statusLabel(flag: boolean) {
					return flag ? "No harness" : "Ready";
				}
				const parkReason = (name: string) => \`\${name} is a deployment\`;
			`),
		).toBe(10);
	});
});
