import { describe, expect, it } from "vitest";

import { diagnosticCount, lintAntiSlopFixture } from "./lint-fixture.ts";

describe("anti-slop interface dictionary rules", () => {
	it("binds unknown, any, and default generic interface arguments", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface GenericDictionary<Value> {
				[key: string]: Value;
			}
			interface DefaultDictionary<Value = unknown> {
				[key: string]: Value;
			}
			const unknownDictionary: GenericDictionary<unknown> = {};
			const anyDictionary: GenericDictionary<any> = {};
			const defaultDictionary: DefaultDictionary = {};
			const safeDictionary: GenericDictionary<string> = {};
			void unknownDictionary;
			void anyDictionary;
			void defaultDictionary;
			void safeDictionary;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(3);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("unknown"))).toHaveLength(
			2,
		);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("any"))).toHaveLength(1);
	});

	it("flags known evidence assigned and asserted to a generic interface dictionary", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface GenericDictionary<Value> {
				[key: string]: Value;
			}
			interface OpenDictionary {
				[key: string]: string;
			}
			const assigned: GenericDictionary<unknown> = { known: "value" };
			const asserted = { known: "value" } as GenericDictionary<unknown>;
			const openDictionary: OpenDictionary = { known: "value" };
			void assigned;
			void asserted;
			void openDictionary;`,
			["no-known-value-widening"],
		);

		expect(diagnosticCount(diagnostics, "no-known-value-widening")).toBe(3);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("generic container")),
		).toHaveLength(2);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("open dictionary")),
		).toHaveLength(1);
	});

	it("flags a generic alias with an unsafe default once where it is used without type arguments", () => {
		// 218934ec: a bare use of a generic alias resolves its `unknown` default, so it must not pass as a
		// plain alias use. The generic declaration and the explicit safe argument stay clean.
		const diagnostics = lintAntiSlopFixture(
			`type DefaultRecord<Value = unknown> = Record<string, Value>;
			const bare: DefaultRecord = {};
			const safe: DefaultRecord<string> = {};
			void bare;
			void safe;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnostics[0]?.message).toContain("unknown value type");
	});

	it("classifies generic and plain alias wrappers around interface dictionaries", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface GenericDictionary<Value> {
				[key: string]: Value;
			}
			type GenericWrapper<Value> = GenericDictionary<Value>;
			type PlainWrapper = GenericDictionary<string>;
			const genericWrapper: GenericWrapper<unknown> = { known: "value" };
			const plainWrapper: PlainWrapper = { known: "value" };
			void genericWrapper;
			void plainWrapper;`,
			["no-unsafe-dictionary-type", "no-known-value-widening"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnosticCount(diagnostics, "no-known-value-widening")).toBe(2);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("generic container")),
		).toHaveLength(1);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("open dictionary")),
		).toHaveLength(1);
	});

	it("collects substituted inherited and merged interface index signatures", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface BaseDictionary<Value> {
				[key: string]: Value;
			}
			interface InheritedDictionary<Payload> extends BaseDictionary<Payload> {}
			interface MergedDictionary<Value> {
				label?: string;
			}
			interface MergedDictionary<Value> {
				[key: string]: Value;
			}
			const inheritedUnsafe: InheritedDictionary<unknown> = {};
			const inheritedSafe: InheritedDictionary<string> = {};
			const mergedUnsafe: MergedDictionary<unknown> = {};
			void inheritedUnsafe;
			void inheritedSafe;
			void mergedUnsafe;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(2);
	});

	it("binds explicit heritage arguments in the caller scope", () => {
		const unsafeDiagnostics = lintAntiSlopFixture(
			`interface Base<A, B> {
				[key: string]: B;
			}
			interface Derived<A, B> extends Base<B, A> {}
			const dictionary: Derived<unknown, string> = {};
			void dictionary;`,
			["no-unsafe-dictionary-type"],
		);
		const safeDiagnostics = lintAntiSlopFixture(
			`interface Base<A, B> {
				[key: string]: B;
			}
			interface Derived<A, B> extends Base<B, A> {}
			const dictionary: Derived<string, unknown> = {};
			void dictionary;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(unsafeDiagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(safeDiagnostics).toEqual([]);
	});
	it("preserves caller substitutions inside nested heritage arguments", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<Value> {
				[key: string]: Value;
			}
			interface Derived<Value> extends Base<Readonly<Value>> {}
			const dictionary: Derived<unknown> = {};
			void dictionary;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnostics[0]?.message).toContain("unknown");
	});
	it("reports concrete alias instantiations outside generic lexical scopes", () => {
		const diagnostics = lintAntiSlopFixture(
			`type Value = unknown;
			interface Dictionary<Entry> {
				[key: string]: Entry;
			}
			function consume<Value>(input: Dictionary<Value>) {
				void input;
			}
			const concreteDictionary: Dictionary<Value> = {};
			void consume;
			void concreteDictionary;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnostics[0]?.message).toContain("unknown");
	});
	it("applies merged interface defaults to every declaration", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Dictionary<Value> {
				[key: string]: Value;
			}
			interface Dictionary<Value = unknown> {}
			const defaultDictionary: Dictionary = {};
			const explicitUnsafeDictionary: Dictionary<any> = {};
			const explicitSafeDictionary: Dictionary<string> = {};
			void defaultDictionary;
			void explicitUnsafeDictionary;
			void explicitSafeDictionary;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(2);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("unknown"))).toHaveLength(
			1,
		);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("any"))).toHaveLength(1);
	});

	it("resolves interface heritage through aliases and transparent wrappers", () => {
		const diagnostics = lintAntiSlopFixture(
			`type Base<Value> = { [key: string]: Value };
			interface AliasDictionary<Value> extends Base<Value> {}
			interface ReadonlyDictionary<Value> extends Readonly<Base<Value>> {}
			const aliasUnsafe: AliasDictionary<unknown> = {};
			const aliasSafe: AliasDictionary<string> = {};
			const readonlyUnsafe: ReadonlyDictionary<any> = {};
			const readonlySafe: ReadonlyDictionary<string> = {};
			void aliasUnsafe;
			void aliasSafe;
			void readonlyUnsafe;
			void readonlySafe;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(2);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("unknown"))).toHaveLength(
			1,
		);
		expect(diagnostics.filter((diagnostic) => diagnostic.message.includes("any"))).toHaveLength(1);
	});
	it("terminates mixed alias and interface heritage cycles", () => {
		const diagnostics = lintAntiSlopFixture(
			`type AliasCycle<Value> = InterfaceCycle<Value>;
			type Base<Value> = { [key: string]: Value };
			interface InterfaceCycle<Value> extends AliasCycle<Value>, Base<Value> {}
			const unsafeCycle: InterfaceCycle<unknown> = {};
			const safeCycle: InterfaceCycle<string> = {};
			void unsafeCycle;
			void safeCycle;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
	});

	it("reports one concrete interface definition once for two consumers", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface DirectUnsafeDictionary {
				[key: string]: unknown;
			}
			const firstDirectConsumer: DirectUnsafeDictionary = {};
			const secondDirectConsumer: DirectUnsafeDictionary = {};
			void firstDirectConsumer;
			void secondDirectConsumer;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnostics[0]?.message).toContain("unknown");
	});

	it("keeps safe, non-dictionary, and cyclic interfaces opaque", () => {
		const safeDiagnostics = lintAntiSlopFixture(
			`interface SafeDictionary {
				[key: string]: string;
			}
			const safeDictionary: SafeDictionary = {};
			void safeDictionary;`,
			["no-unsafe-dictionary-type"],
		);
		const opaqueDiagnostics = lintAntiSlopFixture(
			`interface GenericObject<Value> {
				value: Value;
			}
			interface SelfCycle<Value> extends SelfCycle<Value> {}
			interface LeftCycle<Value> extends RightCycle<Value> {}
			interface RightCycle<Value> extends LeftCycle<Value> {}
			const objectValue: GenericObject<unknown> = { value: "known" };
			const selfCycle: SelfCycle<unknown> = { known: "value" };
			const mutualCycle = { known: "value" } as LeftCycle<unknown>;
			void objectValue;
			void selfCycle;
			void mutualCycle;`,
			["no-unsafe-dictionary-type", "no-known-value-widening"],
		);

		expect(safeDiagnostics).toEqual([]);
		expect(opaqueDiagnostics).toEqual([]);
	});

	it("preserves alias, mapped, and empty-interface dictionary handling", () => {
		const diagnostics = lintAntiSlopFixture(
			`type AliasDictionary<Value> = { [key: string]: Value };
			type MappedDictionary<Key extends string, Value> = { [Property in Key]: Value };
			interface EmptyValue {}
			type EmptyValueDictionary = { [key: string]: EmptyValue };
			const aliasDictionary: AliasDictionary<unknown> = { known: "value" };
			const mappedDictionary: MappedDictionary<string, unknown> = { known: "value" };
			const emptyValueDictionary: EmptyValueDictionary = { known: {} };
			void aliasDictionary;
			void mappedDictionary;
			void emptyValueDictionary;`,
			["no-unsafe-dictionary-type", "no-known-value-widening"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(3);
		expect(diagnosticCount(diagnostics, "no-known-value-widening")).toBe(3);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("generic container")),
		).toHaveLength(2);
		expect(
			diagnostics.filter((diagnostic) => diagnostic.message.includes("open dictionary")),
		).toHaveLength(1);
	});

	it("preserves built-in and shadowed Record handling", () => {
		const builtInDiagnostics = lintAntiSlopFixture(
			`const dictionary: Record<string, unknown> = { known: "value" };
			void dictionary;`,
			["no-unsafe-dictionary-type", "no-known-value-widening"],
		);
		const shadowedDiagnostics = lintAntiSlopFixture(
			`interface Record<Key, Value> {
				key: Key;
				value: Value;
			}
			const record: Record<string, unknown> = { key: "known", value: "known" };
			void record;`,
			["no-unsafe-dictionary-type", "no-known-value-widening"],
		);

		expect(diagnosticCount(builtInDiagnostics, "no-unsafe-dictionary-type")).toBe(1);
		expect(diagnosticCount(builtInDiagnostics, "no-known-value-widening")).toBe(1);
		expect(
			builtInDiagnostics.some((diagnostic) => diagnostic.message.includes("open dictionary")),
		).toBe(true);
		expect(shadowedDiagnostics).toEqual([]);
	});

	it("drops a generic inherited unsafe index signature narrowed by a same-key-kind override", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<Value> {
				[key: string]: Value;
			}
			interface Derived extends Base<unknown> {
				[key: string]: string;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnostics).toEqual([]);
	});

	it("keeps reporting a derived consumer when its body declares no override of an inherited unsafe signature", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base {
				[key: string]: unknown;
			}
			interface Derived extends Base {}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(2);
		expect(diagnostics.every((diagnostic) => diagnostic.message.includes("unknown"))).toBe(true);
	});

	it("still reports a partial override that leaves an inherited unsafe key kind in place", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base {
				[key: string]: unknown;
				[key: number]: unknown;
			}
			interface Derived extends Base {
				[key: string]: string;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(3);
		expect(diagnostics.every((diagnostic) => diagnostic.message.includes("unknown"))).toBe(true);
	});

	it("accepts an inherited unknown dictionary when the override value is a concrete object literal, not flagged as unsafe", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: { id: string };
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(0);
	});

	it("accepts an inherited unknown dictionary when the override value is an array of strings, not flagged as unsafe", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: string[] | readonly string[] | [string, number];
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(0);
	});

	it("accepts an inherited unknown dictionary when the override value is a local string alias, not flagged as unsafe", () => {
		const diagnostics = lintAntiSlopFixture(
			`type Value = string;
			interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: Value;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(0);
	});

	it("keeps an inherited unknown dictionary flagged when the override value is a cyclic local alias", () => {
		const diagnostics = lintAntiSlopFixture(
			`type Loop = Loop[] | string;
			interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: Loop;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBeGreaterThan(0);
	});

	it("keeps an inherited unknown dictionary flagged when the override value is an unresolved imported alias", () => {
		const diagnostics = lintAntiSlopFixture(
			`import type { Imported } from "./other";
			interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: Imported;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBeGreaterThan(0);
	});

	it("keeps an inherited unknown dictionary flagged, without throwing, when the override object literal has an untyped property", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {
				[key: string]: { id; };
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBeGreaterThan(0);
	});

	it("accepts a safe override declared after an inheriting declaration of the same merged interface, not flagged as unsafe", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<V> {
				[key: string]: V;
			}
			interface Derived extends Base<unknown> {}
			interface Derived {
				[key: string]: string;
			}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(0);
	});

	it("accepts a safe override declared before an inheriting declaration of the same merged interface, not flagged as unsafe", () => {
		const diagnostics = lintAntiSlopFixture(
			`interface Base<V> {
				[key: string]: V;
			}
			interface Derived {
				[key: string]: string;
			}
			interface Derived extends Base<unknown> {}
			const derived: Derived = {};
			void derived;`,
			["no-unsafe-dictionary-type"],
		);

		expect(diagnosticCount(diagnostics, "no-unsafe-dictionary-type")).toBe(0);
	});
});
