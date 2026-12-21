// A part of GraphQL, as `gh` sends it (`docs/comm.md`, "Through `gh`"): one document of
// operations and fragments, variables with defaults, aliases, arguments of every literal kind,
// inline fragments and fragment spreads. No directives, no subscriptions, no introspection
// beyond `__typename`. A document is parsed and then checked whole against the schema before
// anything of it runs: a field the schema does not have, or an argument a field does not take,
// is an error before any resolver is called, so that a mutation never half runs for a query
// that asked something this server does not answer.

/// An error that is the asker's to read: said back in `errors`, as GitHub says one.
export class GraphQLError extends Error {
  readonly type?: string;
  constructor(message: string, type?: string) {
    super(message);
    this.type = type;
  }
}

export type FieldDef = {
  /// The type of what it gives: a type of the schema, `[T]` for a list of one, or any other name
  /// for a scalar (`String`, `Int`, an enum).
  type: string;
  /// The arguments it takes, by name.
  args?: readonly string[];
  /// What it gives, from the object it is on. Without one, the object's property of its name,
  /// called with the arguments where it is a function.
  resolve?: (parent: any, args: Record<string, unknown>, ctx: any, info: Info) => unknown;
};

/// What a resolver is told of how it is asked: of a connection, whether its nodes (or edges) are
/// asked for, or only how many there are.
export type Info = { nodes: boolean };

export type TypeDef = {
  fields: Record<string, FieldDef>;
  /// For an interface or a union: the object types that are one.
  possible?: readonly string[];
};

export type Schema = { types: Record<string, TypeDef>; query: string; mutation?: string };

type Value = { var: string } | { list: Value[] } | { object: Record<string, Value> } | { literal: unknown };
type Field = { kind: "field"; alias: string | null; name: string; args: Record<string, Value>; selections: Selection[] | null };
type Inline = { kind: "inline"; on: string | null; selections: Selection[] };
type Spread = { kind: "spread"; name: string };
type Selection = Field | Inline | Spread;
type Operation = { kind: "query" | "mutation"; name: string | null; vars: { name: string; type: string; default: Value | null }[]; selections: Selection[] };
type Fragment = { on: string; selections: Selection[] };
type Document = { operations: Operation[]; fragments: Map<string, Fragment> };

/// How much a document may ask: how deep its selections go, and how many fields it resolves.
export const DEPTH_MAX = 24;
export const RESOLVED_MAX = 100_000;
const TOKENS_MAX = 100_000;
/// How many fields a document comes to with its fragments spread, counted as it is checked: a
/// fragment spread twice in one that is spread twice is four times its fields, and thirty such
/// are a billion from a few lines.
export const EXPANDED_MAX = 50_000;
/// How many nodes a query may come to, as GitHub counts them: each connection's `first` or `last`
/// (100 where neither is given) times those of the connections it is inside.
export const NODES_MAX = 500_000;

/// The end of a query as a whole: nothing more of it runs, and it answers nothing but why.
class Stop extends Error {
  readonly type: string;
  constructor(message: string, type: string) {
    super(message);
    this.type = type;
  }
}

const PUNCT = new Set(["!", "$", "(", ")", ":", "=", "@", "[", "]", "{", "|", "}", "&"]);

type Token = { kind: "punct" | "name" | "int" | "float" | "string" | "spread" | "end"; text: string; value?: unknown; at: number };

function tokens(source: string): Token[] {
  const out: Token[] = [];
  let i = 0;
  const fail = (why: string): never => {
    throw new GraphQLError(`Parse error at ${i}: ${why}`, "PARSE");
  };
  while (i < source.length) {
    const c = source[i]!;
    if (c === " " || c === "\t" || c === "\n" || c === "\r" || c === "," || c === "\ufeff") {
      i++;
      continue;
    }
    if (c === "#") {
      while (i < source.length && source[i] !== "\n" && source[i] !== "\r") i++;
      continue;
    }
    if (out.length >= TOKENS_MAX) fail(`a document is at most ${TOKENS_MAX.toLocaleString("en-US")} tokens`);
    const at = i;
    if (PUNCT.has(c)) {
      out.push({ kind: "punct", text: c, at });
      i++;
      continue;
    }
    if (c === ".") {
      if (source.startsWith("...", i)) {
        out.push({ kind: "spread", text: "...", at });
        i += 3;
        continue;
      }
      fail("`.` is not a token");
    }
    if (/[_A-Za-z]/.test(c)) {
      let j = i + 1;
      while (j < source.length && /[_0-9A-Za-z]/.test(source[j]!)) j++;
      out.push({ kind: "name", text: source.slice(i, j), at });
      i = j;
      continue;
    }
    if (c === "-" || /[0-9]/.test(c)) {
      const m = /^-?(?:0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?/.exec(source.slice(i, i + 64));
      if (!m) fail("not a number");
      const text = m![0];
      if (/[_A-Za-z.]/.test(source[i + text.length] ?? "")) fail("a number runs into a name");
      const float = m![1] !== undefined || m![2] !== undefined;
      const value = Number(text);
      if (!float && !Number.isSafeInteger(value)) fail("an integer out of range");
      out.push({ kind: float ? "float" : "int", text, value, at });
      i += text.length;
      continue;
    }
    if (c === '"') {
      if (source.startsWith('"""', i)) {
        // The first `"""` that is not escaped ends it: `\"""` is three quotes of the string.
        let end = source.indexOf('"""', i + 3);
        while (end > 0 && source[end - 1] === "\\") end = source.indexOf('"""', end + 3);
        if (end < 0) fail("a block string that does not end");
        out.push({ kind: "string", text: '"""', value: blockString(source.slice(i + 3, end).replaceAll('\\"""', '"""')), at });
        i = end + 3;
        continue;
      }
      let j = i + 1;
      let value = "";
      for (;;) {
        if (j >= source.length) fail("a string that does not end");
        const d = source[j]!;
        if (d === '"') break;
        if (d === "\n" || d === "\r") fail("a line end in a string");
        if (d === "\\") {
          const e = source[j + 1];
          const simple: Record<string, string> = { '"': '"', "\\": "\\", "/": "/", b: "\b", f: "\f", n: "\n", r: "\r", t: "\t" };
          if (e !== undefined && e in simple) {
            value += simple[e];
            j += 2;
            continue;
          }
          if (e === "u") {
            const hex = /^[0-9A-Fa-f]{4}/.exec(source.slice(j + 2, j + 6));
            if (!hex) fail("a `\\u` escape is four hex digits");
            value += String.fromCharCode(parseInt(hex![0], 16));
            j += 6;
            continue;
          }
          fail("an escape GraphQL does not have");
        }
        value += d;
        j++;
      }
      out.push({ kind: "string", text: '"', value, at });
      i = j + 1;
      continue;
    }
    fail(`\`${c}\` is not a token`);
  }
  out.push({ kind: "end", text: "", at: i });
  return out;
}

/// A block string's value: its common indentation and its blank first and last lines taken off.
function blockString(raw: string): string {
  const lines = raw.split(/\r\n|\n|\r/);
  let common: number | null = null;
  for (const line of lines.slice(1)) {
    const indent = line.length - line.replace(/^[ \t]+/, "").length;
    if (indent < line.length && (common === null || indent < common)) common = indent;
  }
  const out = lines.map((line, i) => (i === 0 || common === null ? line : line.slice(common)));
  while (out.length > 0 && /^[ \t]*$/.test(out[0]!)) out.shift();
  while (out.length > 0 && /^[ \t]*$/.test(out[out.length - 1]!)) out.pop();
  return out.join("\n");
}

export function parse(source: string): Document {
  const toks = tokens(source);
  let at = 0;
  const peek = () => toks[at]!;
  const fail = (why: string): never => {
    throw new GraphQLError(`Parse error at ${peek().at}: ${why}`, "PARSE");
  };
  const punct = (p: string) => {
    if (peek().kind === "punct" && peek().text === p) {
      at++;
      return true;
    }
    return false;
  };
  const expect = (p: string) => {
    if (!punct(p)) fail(`expected \`${p}\`, found \`${peek().text}\``);
  };
  const name = (): string => {
    if (peek().kind !== "name") fail(`expected a name, found \`${peek().text}\``);
    return toks[at++]!.text;
  };
  const isName = (n: string) => peek().kind === "name" && peek().text === n;
  const typeRef = (): string => {
    let t: string;
    if (punct("[")) {
      t = `[${typeRef()}]`;
      expect("]");
    } else t = name();
    if (punct("!")) t += "!";
    return t;
  };
  const value = (constant: boolean, depth: number): Value => {
    if (depth > DEPTH_MAX) fail("a value nested too deep");
    const t = peek();
    if (t.kind === "punct" && t.text === "$") {
      if (constant) fail("a default is not a variable");
      at++;
      return { var: name() };
    }
    if (punct("[")) {
      const list: Value[] = [];
      while (!punct("]")) list.push(value(constant, depth + 1));
      return { list };
    }
    if (punct("{")) {
      const object: Record<string, Value> = {};
      while (!punct("}")) {
        const key = name();
        if (key in object) fail(`\`${key}\` is said twice`);
        expect(":");
        object[key] = value(constant, depth + 1);
      }
      return { object };
    }
    if (t.kind === "int" || t.kind === "float" || t.kind === "string") {
      at++;
      return { literal: t.value };
    }
    if (t.kind === "name") {
      at++;
      if (t.text === "true") return { literal: true };
      if (t.text === "false") return { literal: false };
      if (t.text === "null") return { literal: null };
      // An enum value is taken as its name.
      return { literal: t.text };
    }
    return fail(`expected a value, found \`${t.text}\``);
  };
  const noDirectives = () => {
    if (peek().kind === "punct" && peek().text === "@") fail("directives are not answered here");
  };
  const selections = (depth: number): Selection[] => {
    if (depth > DEPTH_MAX) fail(`selections nest at most ${DEPTH_MAX} deep`);
    expect("{");
    const out: Selection[] = [];
    while (!punct("}")) {
      if (peek().kind === "spread") {
        at++;
        if (isName("on")) {
          at++;
          const on = name();
          noDirectives();
          out.push({ kind: "inline", on, selections: selections(depth + 1) });
        } else if (peek().kind === "punct" && peek().text === "{") {
          out.push({ kind: "inline", on: null, selections: selections(depth + 1) });
        } else {
          out.push({ kind: "spread", name: name() });
          noDirectives();
        }
        continue;
      }
      let alias: string | null = null;
      let field = name();
      if (punct(":")) {
        alias = field;
        field = name();
      }
      const args: Record<string, Value> = {};
      if (punct("(")) {
        while (!punct(")")) {
          const key = name();
          if (key in args) fail(`the argument \`${key}\` is said twice`);
          expect(":");
          args[key] = value(false, 0);
        }
      }
      noDirectives();
      const sub = peek().kind === "punct" && peek().text === "{" ? selections(depth + 1) : null;
      out.push({ kind: "field", alias, name: field, args, selections: sub });
    }
    if (out.length === 0) fail("a selection is of one field or more");
    return out;
  };
  const doc: Document = { operations: [], fragments: new Map() };
  while (peek().kind !== "end") {
    if (peek().kind === "punct" && peek().text === "{") {
      doc.operations.push({ kind: "query", name: null, vars: [], selections: selections(0) });
      continue;
    }
    const word = name();
    if (word === "fragment") {
      const fragment = name();
      if (fragment === "on") fail("a fragment is not named `on`");
      if (!isName("on")) fail("expected `on`");
      at++;
      const on = name();
      noDirectives();
      if (doc.fragments.has(fragment)) fail(`the fragment \`${fragment}\` is defined twice`);
      doc.fragments.set(fragment, { on, selections: selections(0) });
      continue;
    }
    if (word !== "query" && word !== "mutation") fail(word === "subscription" ? "subscriptions are not answered here" : `expected an operation, found \`${word}\``);
    const op: Operation = { kind: word as "query" | "mutation", name: null, vars: [], selections: [] };
    if (peek().kind === "name") op.name = name();
    if (punct("(")) {
      while (!punct(")")) {
        expect("$");
        const v = name();
        if (op.vars.some((x) => x.name === v)) fail(`the variable \`$${v}\` is defined twice`);
        expect(":");
        const type = typeRef();
        const def = punct("=") ? value(true, 0) : null;
        op.vars.push({ name: v, type, default: def });
      }
    }
    noDirectives();
    op.selections = selections(0);
    doc.operations.push(op);
  }
  if (doc.operations.length === 0) fail("a document has an operation");
  return doc;
}

function unwrap(type: string): { list: boolean; inner: string } {
  const t = type.replace(/!$/, "");
  if (t.startsWith("[")) return { list: true, inner: t.slice(1, -1) };
  return { list: false, inner: t };
}

/// A value as text that is the same for the same value, however its object's keys are ordered.
function canonical(v: Value): string {
  if ("var" in v) return `$${v.var}`;
  if ("list" in v) return `[${v.list.map(canonical).join(",")}]`;
  if ("object" in v) return `{${Object.keys(v.object).sort().map((k) => `${k}:${canonical(v.object[k]!)}`).join(",")}}`;
  return JSON.stringify(v.literal);
}

/// Check a document against the schema, every operation of it and not only the one to run, and
/// pick the operation to run.
function validate(schema: Schema, doc: Document, operationName: string | null): Operation {
  const errors: GraphQLError[] = [];
  const ops = doc.operations;
  let op: Operation | undefined;
  if (operationName) op = ops.find((o) => o.name === operationName);
  else if (ops.length === 1) op = ops[0];
  if (!op) throw new GraphQLError(operationName ? `No operation named "${operationName}"` : "An operation name is needed where a document has more than one operation");
  const names = new Set<string>();
  for (const o of ops) {
    if (o.name === null) continue;
    if (names.has(o.name)) throw new GraphQLError(`The operation \`${o.name}\` is defined twice`);
    names.add(o.name);
  }
  if (ops.length > 1 && ops.some((o) => o.name === null)) throw new GraphQLError("An operation without a name is the only one of its document");
  let expanded = 0;
  const count = () => {
    if (++expanded > EXPANDED_MAX) throw new GraphQLError(`A document comes to at most ${EXPANDED_MAX.toLocaleString("en-US")} fields with its fragments spread`, "MAX_NODE_LIMIT_EXCEEDED");
  };
  const inFlight = new Set<string>();
  const used = new Set<string>();
  // Whether something of type `on` can be something of type `inside`: one is the other, one of
  // the types the other is, or a type both are. A type this schema does not have is never met.
  const kinds = (name: string) => schema.types[name]?.possible ?? [name];
  const possible = (on: string, inside: string) => !schema.types[on] || !schema.types[inside] || kinds(on).some((t) => kinds(inside).includes(t));
  const check = (o: Operation) => {
    const root = o.kind === "query" ? schema.query : schema.mutation;
    if (!root) throw new GraphQLError("Mutations are not answered here");
    const usedVars = new Set<string>();
    const varsOf = (v: Value) => {
      if ("var" in v) usedVars.add(v.var);
      else if ("list" in v) v.list.forEach(varsOf);
      else if ("object" in v) Object.values(v.object).forEach(varsOf);
    };
    const walk = (typeName: string, sels: Selection[]) => {
      const type = schema.types[typeName];
      for (const s of sels) {
        count();
        if (s.kind === "spread") {
          const f = doc.fragments.get(s.name);
          if (!f) {
            errors.push(new GraphQLError(`Fragment ${s.name} was used, but not defined`));
            continue;
          }
          if (inFlight.has(s.name)) {
            errors.push(new GraphQLError(`Fragment ${s.name} contains an infinite loop`));
            continue;
          }
          used.add(s.name);
          if (!possible(f.on, typeName)) {
            errors.push(new GraphQLError(`Fragment ${s.name} on ${f.on} can't be spread inside ${typeName}`));
            continue;
          }
          inFlight.add(s.name);
          if (schema.types[f.on]) walk(f.on, f.selections);
          inFlight.delete(s.name);
          continue;
        }
        if (s.kind === "inline") {
          // A condition on a type this schema does not have is never met: there is nothing of it.
          const on = s.on ?? typeName;
          if (!possible(on, typeName)) {
            errors.push(new GraphQLError(`Fragment on ${on} can't be spread inside ${typeName}`));
            continue;
          }
          if (schema.types[on]) walk(on, s.selections);
          continue;
        }
        Object.values(s.args).forEach(varsOf);
        if (s.name === "__typename") {
          if (s.selections || Object.keys(s.args).length > 0) errors.push(new GraphQLError("`__typename` takes no arguments and no selection"));
          continue;
        }
        const def = type?.fields[s.name];
        if (!def) {
          errors.push(new GraphQLError(`Field '${s.name}' doesn't exist on type '${typeName}'`, "undefinedField"));
          continue;
        }
        for (const arg of Object.keys(s.args)) {
          if (!def.args?.includes(arg)) errors.push(new GraphQLError(`Field '${s.name}' doesn't accept argument '${arg}'`, "argumentNotAccepted"));
        }
        const inner = unwrap(def.type).inner;
        const object = schema.types[inner] !== undefined;
        if (object && !s.selections) errors.push(new GraphQLError(`Field must have selections (field '${s.name}' returns ${inner} but has no selections.)`, "selectionMismatch"));
        else if (!object && s.selections) errors.push(new GraphQLError(`Selections can't be made on scalars (field '${s.name}' returns ${inner} but has selections [${s.selections.length}])`, "selectionMismatch"));
        else if (object) walk(inner, s.selections!);
      }
    };
    walk(root, o.selections);
    for (const name of usedVars) if (!o.vars.some((v) => v.name === name)) errors.push(new GraphQLError(`Variable $${name} is used by ${o.name ?? "anonymous query"} but not declared`));
    for (const v of o.vars) {
      if (!usedVars.has(v.name)) errors.push(new GraphQLError(`Variable $${v.name} is declared by ${o.name ?? "anonymous query"} but not used`));
      if (v.default !== null && !fits(v.type, constant(v.default))) errors.push(new GraphQLError(`Default value for $${v.name} doesn't match type ${v.type}`));
    }
    if (errors.length === 0) merges(root, o.selections);
  };
  // Fields asked under one name in one place are answered as one: the same field with the same
  // arguments, their selections taken together and held to the same, all the way down. Under
  // conditions on two different types, two fields are never both there.
  const merges = (typeName: string, sels: Selection[]) => {
    const byKey = new Map<string, { field: Field; on: string; type: string }[]>();
    const gather = (on: string, list: Selection[]) => {
      for (const s of list) {
        count();
        if (s.kind === "field") {
          const key = s.alias ?? s.name;
          const def = s.name === "__typename" ? null : (schema.types[on]?.fields[s.name] ?? schema.types[typeName]?.fields[s.name]);
          byKey.set(key, [...(byKey.get(key) ?? []), { field: s, on, type: def ? unwrap(def.type).inner : "String" }]);
        } else if (s.kind === "inline") {
          if (schema.types[s.on ?? on]) gather(s.on ?? on, s.selections);
        } else {
          const f = doc.fragments.get(s.name)!;
          if (schema.types[f.on]) gather(f.on, f.selections);
        }
      }
    };
    gather(typeName, sels);
    for (const [key, found] of byKey) {
      const [first, ...rest] = found;
      for (const other of rest) {
        const apart = first!.on !== other.on && first!.on !== typeName && other.on !== typeName;
        if (apart) continue;
        const args = (f: Field) => canonical({ object: f.args });
        if (other.field.name !== first!.field.name || args(other.field) !== args(first!.field)) {
          throw new Aggregate([new GraphQLError(`Field '${key}' conflict because they are different fields or have different arguments. Use different aliases on the fields to fetch both if this was intentional.`, "fieldConflict")]);
        }
      }
      if (schema.types[first!.type]) merges(first!.type, found.flatMap((f) => f.field.selections ?? []));
    }
  };
  for (const o of ops) check(o);
  for (const name of doc.fragments.keys()) if (!used.has(name)) errors.push(new GraphQLError(`Fragment ${name} was defined, but not used`));
  if (errors.length > 0) throw new Aggregate(errors);
  return op;
}

class Aggregate extends Error {
  readonly errors: GraphQLError[];
  constructor(errors: GraphQLError[]) {
    super(errors.map((e) => e.message).join("; "));
    this.errors = errors;
  }
}

export type Answer = { data?: unknown; errors?: { message: string; type?: string; path?: (string | number)[] }[] };

/// Run one operation of a document, as GraphQL runs it: fields of a query at once, of a mutation
/// one after another. Any error that is not a `GraphQLError` is the server's, and is thrown.
export async function execute(schema: Schema, source: string, variables: unknown, operationName: string | null, ctx: unknown): Promise<Answer> {
  let op: Operation;
  let doc: Document;
  try {
    doc = parse(source);
    op = validate(schema, doc, operationName);
  } catch (error) {
    if (error instanceof Aggregate) return { errors: error.errors.map((e) => ({ message: e.message, ...(e.type ? { type: e.type } : {}) })) };
    if (error instanceof GraphQLError) return { errors: [{ message: error.message, ...(error.type ? { type: error.type } : {}) }] };
    throw error;
  }
  if (variables !== null && variables !== undefined && (typeof variables !== "object" || Array.isArray(variables))) return { errors: [{ message: "`variables` is an object" }] };
  const given = (variables ?? {}) as Record<string, unknown>;
  const vars: Record<string, unknown> = {};
  const errors: NonNullable<Answer["errors"]> = [];
  for (const v of op.vars) {
    const value = v.name in given ? given[v.name] : v.default ? constant(v.default) : null;
    if (!fits(v.type, value)) {
      errors.push({ message: `Variable $${v.name} of type ${v.type} was provided invalid value` });
      continue;
    }
    vars[v.name] = value ?? null;
  }
  if (errors.length > 0) return { errors };
  const resolve = (v: Value): unknown => {
    if ("var" in v) return vars[v.var] ?? null;
    if ("list" in v) return v.list.map(resolve);
    if ("object" in v) return Object.fromEntries(Object.entries(v.object).map(([k, x]) => [k, resolve(x)]));
    return v.literal;
  };
  // How many nodes it could come to, before anything runs (hundred and first round: three levels
  // of `issues(first: 100)` held the server 26 s).
  // Each field with the type it is asked of: an inline fragment or a fragment says its own. One
  // on a type this schema does not have is never met, and is not opened: it was not checked (a
  // review of mizchi/newvcs#110: one that spread itself was followed without end).
  const fieldsOf = (on: string, sels: Selection[]): [string, Field][] =>
    sels.flatMap((x): [string, Field][] => {
      if (x.kind === "field") return [[on, x]];
      const [at, inside] = x.kind === "inline" ? [x.on ?? on, x.selections] : [doc.fragments.get(x.name)!.on, doc.fragments.get(x.name)!.selections];
      return schema.types[at] ? fieldsOf(at, inside) : [];
    });
  const typeOf = (on: string, name: string) => {
    const t = schema.types[on];
    const def = t?.fields[name] ?? t?.possible?.map((p) => schema.types[p]?.fields[name]).find((d) => d !== undefined);
    return def ? unwrap(def.type).inner : null;
  };
  let nodes = 0;
  const count = (on: string, sels: Selection[], times: number) => {
    // Fields of one name asked of one type are one field, with all of their selections, as they
    // are run (a review of mizchi/newvcs#110: each was counted).
    const named = new Map<string, [string, Field, Selection[]]>();
    for (const [at, f] of fieldsOf(on, sels)) {
      const key = `${at}\0${f.alias ?? f.name}`;
      const found = named.get(key);
      if (found) found[2].push(...(f.selections ?? []));
      else named.set(key, [at, f, [...(f.selections ?? [])]]);
    }
    for (const [at, f, selections] of named.values()) {
      const type = typeOf(at, f.name);
      if (type === null) continue;
      let inner = times;
      if (type.endsWith("Connection")) {
        const asked = [f.args.first, f.args.last].map((v) => (v ? resolve(v) : null)).find((v) => typeof v === "number");
        // Asked with neither, a page of 100 where its nodes are asked for, and none where only how
        // many there are is (as GitHub counts it).
        const nodesAsked = fieldsOf(type, selections).some(([, x]) => x.name === "nodes" || x.name === "edges");
        inner = times * (typeof asked === "number" && asked >= 0 ? asked : nodesAsked ? 100 : 0);
        nodes += inner;
        if (nodes > NODES_MAX) {
          throw new Stop(`By the time this query traverses to the ${f.name} connection, it is requesting up to ${nodes.toLocaleString("en-US")} possible nodes which exceeds the maximum limit of ${NODES_MAX.toLocaleString("en-US")}.`, "MAX_NODE_LIMIT_EXCEEDED");
        }
      }
      if (selections.length > 0) count(type, selections, inner);
    }
  };
  let resolved = 0;
  let stopped: Stop | null = null;
  const matches = (runtime: string, on: string | null) => on === null || on === runtime || (schema.types[on]?.possible?.includes(runtime) ?? false);
  const collect = (runtime: string, sels: Selection[], into: Map<string, Field[]>) => {
    for (const s of sels) {
      if (s.kind === "field") {
        const key = s.alias ?? s.name;
        into.set(key, [...(into.get(key) ?? []), s]);
      } else if (s.kind === "inline") {
        if (matches(runtime, s.on)) collect(runtime, s.selections, into);
      } else {
        const f = doc.fragments.get(s.name)!;
        if (matches(runtime, f.on)) collect(runtime, f.selections, into);
      }
    }
  };
  const object = async (declared: string, value: any, sels: Selection[], path: (string | number)[], serial: boolean): Promise<Record<string, unknown>> => {
    const runtime: string = value?.__typename ?? declared;
    const fields = new Map<string, Field[]>();
    collect(runtime, sels, fields);
    const out: Record<string, unknown> = {};
    const one = async (key: string, nodes: Field[]) => {
      const node = nodes[0]!;
      if (stopped) throw stopped;
      if (++resolved > RESOLVED_MAX) throw (stopped = new Stop(`A query resolves at most ${RESOLVED_MAX.toLocaleString("en-US")} fields`, "MAX_NODE_LIMIT_EXCEEDED"));
      if (node.name === "__typename") return void (out[key] = runtime);
      const def = schema.types[runtime]?.fields[node.name] ?? schema.types[declared]!.fields[node.name]!;
      const args = Object.fromEntries(Object.entries(node.args).map(([k, v]) => [k, resolve(v)]));
      const sub = nodes.flatMap((n) => n.selections ?? []);
      try {
        if (unwrap(def.type).inner.endsWith("Connection") && args.first != null && args.last != null) {
          throw new GraphQLError(`Passing both \`first\` and \`last\` to paginate the \`${node.name}\` connection is not supported.`);
        }
        // A property that is a function is called for the value, with the field's arguments.
        const inner = unwrap(def.type).inner;
        const info: Info = { nodes: inner.endsWith("Connection") && fieldsOf(inner, sub).some(([, x]) => x.name === "nodes" || x.name === "edges") };
        const own = def.resolve ? def.resolve(value, args, ctx, info) : value?.[node.name];
        const got = await (typeof own === "function" ? own.call(value, args, ctx, info) : own);
        out[key] = await complete(def.type, got, sub, [...path, key]);
      } catch (error) {
        if (!(error instanceof GraphQLError)) throw error;
        out[key] = null;
        errors.push({ message: error.message, ...(error.type ? { type: error.type } : {}), path: [...path, key] });
      }
    };
    if (serial) {
      // A mutation's fields each change something: one stopped at the limit is that field's
      // error, what those before it did stands in the answer, and those after it are not done.
      for (const [key, nodes] of fields) {
        if (stopped) {
          out[key] = null;
          errors.push({ message: "not done: the request was stopped before it", path: [...path, key] });
          continue;
        }
        try {
          await one(key, nodes);
        } catch (error) {
          if (!(error instanceof Stop)) throw error;
          out[key] = null;
          errors.push({ message: error.message, type: error.type, path: [...path, key] });
        }
      }
    } else await Promise.all([...fields].map(([key, nodes]) => one(key, nodes)));
    return out;
  };
  const complete = async (type: string, value: unknown, sels: Selection[], path: (string | number)[]): Promise<unknown> => {
    if (value === null || value === undefined) return null;
    const { list, inner } = unwrap(type);
    if (list) {
      if (!Array.isArray(value)) throw new Error(`a resolver gave ${typeof value} for a list at ${path.join(".")}`);
      return Promise.all(value.map((v, i) => complete(inner, v, sels, [...path, i])));
    }
    if (schema.types[inner]) return object(inner, value, sels, path, false);
    return value;
  };
  const root = op.kind === "query" ? schema.query : schema.mutation!;
  try {
    count(root, op.selections, 1);
    const data = await object(root, {}, op.selections, [], op.kind === "mutation");
    if (stopped && op.kind !== "mutation") throw stopped;
    return errors.length > 0 ? { data, errors } : { data };
  } catch (error) {
    if (error instanceof Stop) return { errors: [{ message: error.message, type: error.type }] };
    throw error;
  }
}

/// Whether a value is one of a variable's type, as far as the type is one GraphQL defines: a
/// type of the schema's own is the resolver's to check. A single value is a list of one.
function fits(type: string, value: unknown): boolean {
  if (type.endsWith("!")) return value !== null && value !== undefined && fits(type.slice(0, -1), value);
  if (value === null || value === undefined) return true;
  if (type.startsWith("[")) return Array.isArray(value) ? value.every((x) => fits(type.slice(1, -1), x)) : fits(type.slice(1, -1), value);
  switch (type) {
    case "Int":
      return Number.isInteger(value) && (value as number) >= -(2 ** 31) && (value as number) <= 2 ** 31 - 1;
    case "Float":
      return typeof value === "number" && Number.isFinite(value);
    case "String":
      return typeof value === "string";
    case "Boolean":
      return typeof value === "boolean";
    case "ID":
      return typeof value === "string" || Number.isInteger(value);
    default:
      return true;
  }
}

function constant(v: Value): unknown {
  if ("list" in v) return v.list.map(constant);
  if ("object" in v) return Object.fromEntries(Object.entries(v.object).map(([k, x]) => [k, constant(x)]));
  if ("literal" in v) return v.literal;
  return null;
}
