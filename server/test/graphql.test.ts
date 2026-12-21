// The part of GraphQL the server answers `gh` with (`src/graphql.ts`): parsed, checked whole
// against the schema before anything runs, and run.
import assert from "node:assert/strict";
import { test } from "node:test";
import { execute, GraphQLError, type Schema } from "../src/graphql.ts";

const schema = (log: string[] = []): Schema => ({
  query: "Query",
  mutation: "Mutation",
  types: {
    Query: {
      fields: {
        repository: { type: "Repository", args: ["owner", "name"], resolve: (_p, a) => (a.name === "none" ? null : { name: a.name, owner: a.owner }) },
        node: { type: "Node", args: ["id"], resolve: (_p, a) => (a.id === "u" ? { __typename: "User", login: "alice" } : { __typename: "Issue", number: 1, title: "t" }) },
        boom: { type: "String", resolve: () => { throw new GraphQLError("no such thing", "NOT_FOUND"); } },
      },
    },
    Mutation: {
      fields: {
        write: { type: "Repository", args: ["input"], resolve: (_p, a) => (log.push(JSON.stringify(a.input)), { name: "w", owner: "o" }) },
      },
    },
    Repository: {
      fields: {
        name: { type: "String" },
        owner: { type: "String" },
        issues: { type: "IssueConnection", args: ["first", "states", "filterBy", "orderBy"], resolve: (_p, a) => ({ args: a, nodes: [{ number: 2, title: "b" }, { number: 1, title: "a" }] }) },
      },
    },
    IssueConnection: { fields: { nodes: { type: "[Issue]" }, args: { type: "JSON" } } },
    Issue: { fields: { number: { type: "Int" }, title: { type: "String" } } },
    User: { fields: { login: { type: "String" } } },
    Node: { fields: {}, possible: ["Issue", "User"] },
  },
});

test("fragments, variables with defaults, aliases and arguments of every kind", async () => {
  const query = `fragment issue on Issue {number,title}
	query IssueList($owner: String!, $repo: String!, $limit: Int, $states: [IssueState!] = OPEN, $assignee: String) {
		repository(owner: $owner, name: $repo) {
			n: name
			issues(first: $limit, orderBy: {field: CREATED_AT, direction: DESC}, states: $states, filterBy: {assignee: $assignee}) {
				nodes { ...issue, __typename }
				args
			}
		}
	}`;
  const answer = await execute(schema(), query, { owner: "o", repo: "r", limit: 30 }, null, {});
  assert.deepEqual(answer, {
    data: {
      repository: {
        n: "r",
        issues: {
          nodes: [
            { number: 2, title: "b", __typename: "Issue" },
            { number: 1, title: "a", __typename: "Issue" },
          ],
          args: { first: 30, orderBy: { field: "CREATED_AT", direction: "DESC" }, states: "OPEN", filterBy: { assignee: null } },
        },
      },
    },
  });
});

test("inline fragments are taken by the type of what is there", async () => {
  const answer = await execute(schema(), `{ a: node(id: "u") { __typename ...on User { login } ... on Issue { number } } b: node(id: "i") { ...on User { login } ...on Issue { title } ...on Bot { login } } }`, {}, null, {});
  assert.deepEqual(answer, { data: { a: { __typename: "User", login: "alice" }, b: { title: "t" } } });
});

test("a field or an argument the schema does not have refuses the whole document before anything runs", async () => {
  const log: string[] = [];
  const answer = await execute(schema(log), `mutation W($input: WriteInput!) { write(input: $input) { name, stars } }`, { input: { body: "x" } }, null, {});
  assert.deepEqual(answer.errors?.map((e) => e.message), ["Field 'stars' doesn't exist on type 'Repository'"]);
  assert.equal(answer.data, undefined);
  assert.deepEqual(log, [], "the mutation did not run");
  const args = await execute(schema(), `{ repository(owner: "o", name: "r", followRenames: true) { name } }`, {}, null, {});
  assert.deepEqual(args.errors?.map((e) => e.message), ["Field 'repository' doesn't accept argument 'followRenames'"]);
});

test("selections where there are none, and none where there must be some, are refused", async () => {
  assert.match((await execute(schema(), `{ repository(owner: "o", name: "r") }`, {}, null, {})).errors![0]!.message, /must have selections/);
  assert.match((await execute(schema(), `{ repository(owner: "o", name: "r") { name { x } } }`, {}, null, {})).errors![0]!.message, /can't be made on scalars/);
});

test("a variable that is needed and not given, or used and not declared, is an error", async () => {
  assert.match((await execute(schema(), `query Q($owner: String!) { repository(owner: $owner, name: "r") { name } }`, {}, null, {})).errors![0]!.message, /\$owner of type String! was provided invalid value/);
  assert.match((await execute(schema(), `query Q { repository(owner: $owner, name: "r") { name } }`, {}, null, {})).errors![0]!.message, /\$owner is used by Q but not declared/);
});

test("a resolver's error is said at its path, beside what else was answered", async () => {
  const answer = await execute(schema(), `{ boom repository(owner: "o", name: "r") { name } }`, {}, null, {});
  assert.deepEqual(answer, { data: { boom: null, repository: { name: "r" } }, errors: [{ message: "no such thing", type: "NOT_FOUND", path: ["boom"] }] });
});

test("what is not GraphQL, or not answered here, is a parse error and nothing more", async () => {
  for (const doc of [`{ a`, `subscription S { a }`, `{ repository(owner: "o\n") { name } }`, `{ repository @include(if: true) { name } }`, `query { repository(owner: 1e999999x) { name } }`]) {
    const answer = await execute(schema(), doc, {}, null, {});
    assert.ok(answer.errors && answer.errors.length > 0 && answer.data === undefined, doc);
  }
  // A fragment that spreads itself is refused rather than followed.
  const loop = await execute(schema(), `fragment a on Issue { ...b } fragment b on Issue { ...a } { node(id: "i") { ...a } }`, {}, null, {});
  assert.match(loop.errors![0]!.message, /infinite loop/);
  // Selections nested past the bound are refused as they are read.
  const deep = `{ ${"node(id: \"i\") { ...on Issue { ".repeat(20)}number${" } }".repeat(20)} }`;
  assert.match((await execute(schema(), deep, {}, null, {})).errors![0]!.message, /nest at most/);
});

test("of a mutation's fields, each runs after the one before it", async () => {
  const log: string[] = [];
  const answer = await execute(schema(log), `mutation { a: write(input: {n: 1}) { name } b: write(input: {n: 2, s: """\n  x\n   y\n"""}) { name } }`, {}, null, {});
  assert.deepEqual(answer, { data: { a: { name: "w" }, b: { name: "w" } } });
  assert.deepEqual(log, ['{"n":1}', '{"n":2,"s":"x\\n y"}']);
});

test("an escaped triple quote does not end a block string", async () => {
  const log: string[] = [];
  const answer = await execute(schema(log), `mutation { write(input: {s: """a \\""" b"""}) { name } }`, {}, null, {});
  assert.deepEqual(answer, { data: { write: { name: "w" } } });
  assert.deepEqual(log, ['{"s":"a \\"\\"\\" b"}']);
});

test("fragments that spread one another twice over are bounded as they are expanded, not when they run", async () => {
  const fragments = [`fragment F0 on Query { __typename }`];
  for (let n = 1; n <= 30; n++) fragments.push(`fragment F${n} on Query { ...F${n - 1} ...F${n - 1} }`);
  const started = Date.now();
  const answer = await execute(schema(), `${fragments.join("\n")}\n{ ...F30 }`, {}, null, {});
  assert.ok(Date.now() - started < 2_000, "refused at once");
  assert.equal(answer.data, undefined);
  assert.match(answer.errors![0]!.message, /fields/);
});

test("every operation of a document is checked, not only the one that runs", async () => {
  const log: string[] = [];
  const answer = await execute(schema(log), `mutation W { write(input: {n: 1}) { name } } query Bad { noSuchField }`, {}, "W", {});
  assert.deepEqual(answer.errors?.map((e) => e.message), ["Field 'noSuchField' doesn't exist on type 'Query'"]);
  assert.deepEqual(log, [], "the mutation did not run");
});

test("two fields under one name are one field: with other arguments or another field, they are refused", async () => {
  const log: string[] = [];
  const answer = await execute(schema(log), `mutation { x: write(input: {n: 1}) { name } x: write(input: {n: 2}) { owner } }`, {}, null, {});
  assert.match(answer.errors![0]!.message, /Field 'x' conflict/);
  assert.deepEqual(log, [], "nothing ran");
  const other = await execute(schema(), `{ x: boom x: repository(owner: "o", name: "r") { name } }`, {}, null, {});
  assert.match(other.errors![0]!.message, /Field 'x' conflict/);
  // The same field asked twice with the same arguments is one, its selections merged.
  const same = await execute(schema(), `{ r: repository(owner: "o", name: "r") { name } r: repository(name: "r", owner: "o") { owner } }`, {}, null, {});
  assert.deepEqual(same, { data: { r: { name: "r", owner: "o" } } });
});

// A repository of 100 issues, each of which names its repository: connections inside
// connections, as GitHub's schema has them. Each listing is counted.
const nested = (calls: { n: number }): Schema => {
  const repo = { name: "r" };
  const issues = Array.from({ length: 100 }, (_, i) => ({ number: i + 1, title: "t", repository: repo }));
  return {
    query: "Query",
    types: {
      Query: { fields: { repository: { type: "Repository", args: ["owner", "name"], resolve: () => repo } } },
      Repository: { fields: { name: { type: "String" }, issues: { type: "IssueConnection", args: ["first", "last"], resolve: (_p, a) => (calls.n++, { nodes: issues.slice(0, (a.first ?? a.last ?? 100) as number), totalCount: 100 }) } } },
      IssueConnection: { fields: { nodes: { type: "[Issue]" }, totalCount: { type: "Int" } } },
      Issue: { fields: { number: { type: "Int" }, title: { type: "String" }, repository: { type: "Repository" } } },
    },
  };
};

test("a query that could come to more than 500,000 nodes is refused before anything runs, as GitHub refuses it", async () => {
  // The server adversary of the hundred and first round: three levels of `issues(first: 100)`
  // from a read key held the server 26 s, and four 85 s.
  const calls = { n: 0 };
  const query = `query($n: Int) { repository(owner: "o", name: "r") { issues(first: 100) { nodes { repository { issues(first: $n) { nodes { repository { issues(first: 100) { totalCount } } } } } } } } }`;
  const answer = await execute(nested(calls), query, { n: 50 }, null, {});
  assert.equal(answer.data, undefined);
  assert.deepEqual(answer.errors, [
    { message: "By the time this query traverses to the issues connection, it is requesting up to 505,100 possible nodes which exceeds the maximum limit of 500,000.", type: "MAX_NODE_LIMIT_EXCEEDED" },
  ]);
  assert.equal(calls.n, 0);
  // As many as may be asked for are answered.
  const fewer = await execute(nested(calls), query, { n: 49 }, null, {});
  assert.equal(fewer.errors, undefined);
  assert.equal(calls.n, 1 + 100 + 100 * 49);
  // A connection asked for how many it has, and for none of its nodes, is no page of them: as on
  // GitHub, where `gh pr list --json` asks `reactionGroups { users { totalCount } }` of each.
  const counted = await execute(nested(calls), `{ repository(owner: "o", name: "r") { issues(first: 100) { nodes { repository { issues(first: 100) { nodes { repository { issues { totalCount } } } } } } } } }`, {}, null, {});
  assert.equal(counted.errors, undefined);
});

test("a field asked twice under one name is counted once, as it is run once", async () => {
  // A review of mizchi/newvcs#110: the same connection asked twice under one key was counted
  // twice, and a query GitHub answers was refused.
  const calls = { n: 0 };
  // 100 + 10,000 + 240,000 nodes: asked twice, 500,200 if each were counted.
  const inner = `issues(first: 100) { nodes { repository { issues(first: 100) { nodes { repository { issues(first: 24) { totalCount } } } } } } }`;
  const answer = await execute(nested(calls), `{ repository(owner: "o", name: "r") { ${inner} ${inner} } }`, {}, null, {});
  assert.equal(answer.errors, undefined, JSON.stringify(answer.errors));
  assert.equal(calls.n, 1 + 100 + 10_000);
});

test("a fragment on a type the schema does not have is not opened, however it spreads", async () => {
  // A review of mizchi/newvcs#110: such a fragment's body was passed over when the document was
  // checked, and opened when its nodes were counted: one that spreads itself never ended, and
  // thirty that each spread the one before twice were a billion fields.
  const loop = await execute(nested({ n: 0 }), `{ __typename ...F } fragment F on Unknown { ...F }`, {}, null, {});
  assert.deepEqual(loop, { data: { __typename: "Query" } });
  const chain = Array.from({ length: 30 }, (_, i) => `fragment F${i + 1} on Unknown { ${i === 0 ? "__typename" : `...F${i} ...F${i}`} }`).join(" ");
  const started = performance.now();
  const wide = await execute(nested({ n: 0 }), `{ __typename ...F30 } ${chain}`, {}, null, {});
  // What F30 spreads is never opened, so the rest are fragments nothing uses.
  assert.equal(wide.data, undefined);
  assert.deepEqual(wide.errors?.[0], { message: "Fragment F1 was defined, but not used" });
  assert.ok(performance.now() - started < 1000);
});

test("a query that resolves as many fields as it may is stopped there, whole", async () => {
  const calls = { n: 0 };
  const fields = Array.from({ length: 12 }, (_, i) => `t${i}: title`).join(" ");
  const answer = await execute(nested(calls), `{ repository(owner: "o", name: "r") { issues(first: 100) { nodes { repository { issues(first: 100) { nodes { ${fields} } } } } } } }`, {}, null, {});
  assert.equal(answer.data, undefined);
  // One error, not one for each field past the limit.
  assert.deepEqual(answer.errors, [{ message: "A query resolves at most 100,000 fields", type: "MAX_NODE_LIMIT_EXCEEDED" }]);
});

test("a mutation stopped at as many fields as it may keeps the answers of what it did", async () => {
  // A review of mizchi/newvcs#110: the whole answer was dropped, writes that had landed with it.
  const log: string[] = [];
  const base = nested({ n: 0 });
  const s: Schema = { ...base, mutation: "Mutation", types: { ...base.types, Mutation: { fields: { write: { type: "Repository", args: ["n"], resolve: (_p, a) => (log.push(String(a.n)), { name: "r" }) } } } } };
  // The issues of an issue's repository are counted where they are asked for, as a query's are.
  s.types.Repository!.fields.issues!.resolve = (_p, a) => ({ nodes: Array.from({ length: (a.first ?? 100) as number }, (_, i) => ({ number: i + 1, title: "t", repository: { name: "r" } })), totalCount: 100 });
  const fields = Array.from({ length: 12 }, (_, i) => `t${i}: title`).join(" ");
  const answer = await execute(s, `mutation { a: write(n: 1) { name } b: write(n: 2) { issues(first: 100) { nodes { repository { issues(first: 100) { nodes { ${fields} } } } } } } c: write(n: 3) { name } }`, {}, null, {});
  assert.deepEqual(log, ["1", "2"]);
  assert.deepEqual(answer.data, { a: { name: "r" }, b: null, c: null });
  assert.deepEqual(answer.errors, [
    { message: "A query resolves at most 100,000 fields", type: "MAX_NODE_LIMIT_EXCEEDED", path: ["b"] },
    { message: "not done: the request was stopped before it", path: ["c"] },
  ]);
});

test("what the GraphQL specification refuses is refused: unused fragments and variables, impossible fragments, defaults of the wrong type", async () => {
  // Hundred and first round: each of these was answered.
  const said = async (query: string, variables: unknown = {}) => (await execute(schema(), query, variables, null, {})).errors?.map((e) => e.message) ?? [];
  assert.deepEqual(await said(`{ repository(owner: "o", name: "r") { name } } fragment Unused on Query { __typename }`), ["Fragment Unused was defined, but not used"]);
  assert.deepEqual(await said(`query Q($x: [[Int]]) { repository(owner: "o", name: "r") { name } }`, { x: [[1]] }), ["Variable $x is declared by Q but not used"]);
  assert.deepEqual(await said(`{ repository(owner: "o", name: "r") { ... on User { login } } }`), ["Fragment on User can't be spread inside Repository"]);
  assert.deepEqual(await said(`{ repository(owner: "o", name: "r") { ...u } } fragment u on User { login }`), ["Fragment u on User can't be spread inside Repository"]);
  assert.deepEqual(await said(`query Q($n: Int = "s") { repository(owner: "o", name: "r") { issues(first: $n) { args } } }`), ['Default value for $n doesn\'t match type Int']);
  assert.deepEqual(await said(`query Q($n: Int) { repository(owner: "o", name: "r") { issues(first: $n) { args } } }`, { n: "s" }), ["Variable $n of type Int was provided invalid value"]);
  // An Int is a signed 32-bit number, the least of them included (a review of mizchi/newvcs#110).
  const int = async (n: number) => (await said(`query Q($n: Int) { repository(owner: "o", name: "r") { issues(first: $n) { args } } }`, { n })).includes("Variable $n of type Int was provided invalid value");
  assert.deepEqual(await Promise.all([-(2 ** 31) - 1, -(2 ** 31), 2 ** 31 - 1, 2 ** 31].map(int)), [true, false, false, true]);
  // What is possible still is: a fragment on an interface inside one of its types, and the other way.
  assert.deepEqual(await said(`{ node(id: "u") { ... on User { login } } repository(owner: "o", name: "r") { issues(first: 1) { nodes { ... on Node { __typename } } } } }`), []);
  assert.deepEqual(await said(`query Q($n: Int = 3, $s: [String!] = "a", $f: Float = 1) { repository(owner: "o", name: $s) { issues(first: $n, states: $f) { args } } }`), []);
});
