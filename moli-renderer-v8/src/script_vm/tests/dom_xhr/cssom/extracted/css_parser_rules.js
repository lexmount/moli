(async () => {
  function check(ok, name) { if (!ok) throw new Error(name); }
  async function rejects(promise, name) {
    check(promise instanceof Promise, "missing promise");
    try {
      await promise;
    } catch (e) {
      check(e.name === name, name + " expected, got " + e);
      return;
    }
    throw new Error("missing " + name);
  }
  const decl = CSS.parseDeclaration(' --Item:fn("a;b",2px) !important ');
  check(decl instanceof CSSParserDeclaration && decl instanceof CSSParserRule &&
    decl.name === "--Item" && Object.isFrozen(decl.body), "single declaration");
  const fn = decl.body[0];
  fn.args[1][0].value = 3;
  check(String(decl) === '--Item:fn("a;b",3px) !important', "live declaration");
  let thrown;
  try { CSS.parseDeclaration("no colon"); } catch(e) { thrown = e.name; }
  check(thrown === "SyntaxError", "sync syntax error");
  const decls = await CSS.parseDeclarationList("bad; x: one; @apply foo; y: 'a;b';");
  check(decls.length === 3 && decls[0].name === "x" && decls[1].body === null &&
        decls[2].name === "y" && !Object.isFrozen(decls), "list recovery");
  const sheet = await CSS.parseStylesheet('<!-- @import "foo"; @media screen { .x {color:red; --k:f(1,2)} } -->');
  const media = sheet[1], rule = media.body[0];
  check(sheet.length === 2 && sheet[0] instanceof CSSParserAtRule &&
        sheet[0].body === null && String(sheet[0]) === '@import "foo";', "at-statement");
  check(media.name === "media" && rule instanceof CSSParserQualifiedRule &&
        rule.body[0] instanceof CSSParserDeclaration && rule.body[1].name === "--k",
        "nested sheet");
  check(Object.isFrozen(media.prelude) && Object.isFrozen(media.body) &&
        Object.isFrozen(rule.prelude) && Object.isFrozen(rule.body), "frozen rule lists");
  const parsedAgain = await CSS.parseRule(String(media));
  check(parsedAgain.body[0].body[1].body[0].args.length === 2, "rule roundtrip");
  check((await CSS.parseRuleList("@a; @b{}")).length === 2, "rule list");
  const custom = await CSS.parseRule("@custom{x:10px}", {atRules:{custom:"declarations"}});
  check(custom.body[0].body[0].unit === "px", "custom at-rule grammar");
  const other = frames[0];
  const foreign = await other.CSS.parseRule(".a{y:3}");
  const created = new CSSParserAtRule("media", [" ", CSS.parseValue("screen")], new Set([foreign]));
  check(created.body[0] === foreign && foreign instanceof other.CSSParserRule &&
        String(created) === "@media screen{.a{y:3;}}", "constructed rule");
  check(new CSSParserQualifiedRule([]).body.length === 0 &&
        new CSSParserDeclaration("x").body.length === 0, "default empty bodies");
  await rejects(CSS.parseRule("x{} y{}"), "SyntaxError");
  await rejects(CSS.parseRule("x"), "SyntaxError");
  await rejects(CSS.parseRule(), "TypeError");
  await rejects(CSS.parseRule(Symbol()), "TypeError");
  await rejects(CSS.parseStylesheet("x{}", { get atRules() {throw new RangeError()} }), "RangeError");
  const encoded = new TextEncoder().encode("p{--x:π}");
  const input = new ReadableStream({start(c) {
    c.enqueue(encoded.slice(0, -2)); c.enqueue(encoded.slice(-2)); c.close();
  }});
  const parsed = await CSS.parseRule(input);
  check(parsed.body[0].body[0].value === "π" && !input.locked, "split UTF-8 source");
  const text = new ReadableStream({start(c) { c.enqueue("a{"); c.enqueue("}"); c.close(); }});
  check((await CSS.parseStylesheet(text)).length === 1, "text stream");
  const broken = new ReadableStream({start(c) {c.error(new RangeError())}});
  await rejects(CSS.parseRule(broken), "RangeError");
  check(!broken.locked, "failed stream lock");
  const locked = new ReadableStream();
  locked.getReader();
  await rejects(CSS.parseRule(locked), "TypeError");
  return "ok";
})().then(value => globalThis.parserResult = value, error => globalThis.parserResult = String(error));
