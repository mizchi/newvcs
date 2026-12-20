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
