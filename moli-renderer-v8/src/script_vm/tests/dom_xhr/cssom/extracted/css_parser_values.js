(() => {
  function check(ok, name) { if (!ok) throw new Error(name); }
  function throws(name, run) {
    try { run(); } catch (e) {
      check(e.name === name, name + " expected, got " + e);
      return;
    }
    throw new Error("missing " + name);
  }

  const px = CSS.parseValue(" /*before*/ 1.25pX ");
  check(px instanceof CSSUnitValue && px.unit === "px" && px.value === 1.25, "length");
  check(CSS.parseValue("50%").value === 50 && CSS.parseValue("-2e2").value === -200, "numbers");
  const ident = CSS.parseValue("f\\6fo");
  check(ident instanceof CSSKeywordValue && ident.value === "foo", "escaped ident");
  check(CSS.parseValue("12future") === "12future", "unknown dimension");
  check(CSS.parseValue('","') === '","', "string token");
  const list = CSS.parseValueList("a/**/b #ff0 / 3");
  check(!Object.isFrozen(list) && list.map(String).join("") === "ab #ff0 / 3", "component list");
  check(list[0].value === "a" && list[1].value === "b", "comment boundary");
  const groups = CSS.parseCommaValueList('x,[a,b],fn("a,b",2px),,');
  check(groups.length === 5 && !groups[3].length && !groups[4].length, "empty comma components");
  const block = groups[1][0], fn = groups[2][0];
  check(block instanceof CSSParserBlock && block instanceof CSSParserValue &&
        block.name === "[]" && block.body.length === 3 && String(block) === "[a,b]", "block");
  check(fn instanceof CSSParserFunction && fn instanceof CSSParserValue &&
        fn.name === "fn" && fn.args.length === 2 && fn.args[0][0] === '"a,b"',
        "function arguments");
  check(Object.isFrozen(block.body) && Object.isFrozen(fn.args) && Object.isFrozen(fn.args[0]),
        "nested frozen arrays");
  fn.args[1][0].value = 4;
  check(String(fn) === 'fn("a,b",4px)', "live numeric component");
  check(String(CSS.parseValue("a(b/**/c)")) === "a(b/**/c)", "preserved token boundary");
  check(String(CSS.parseValue("[(x){y}]")) === "[(x){y}]", "nested blocks");

  const other = frames[0];
  const foreign = other.CSS.parseValue("f()");
  const items = new Set([foreign]);
  const built = new CSSParserBlock("{}", items);
  items.clear();
  check(built.body[0] === foreign && String(built) === "{f()}", "sequence copy and identity");
  check(foreign instanceof other.CSSParserFunction && !(foreign instanceof CSSParserFunction) &&
        Object.getPrototypeOf(foreign.args) === other.Array.prototype, "parsing realm");
  const wrap = new CSSParserFunction("wrap me", [[built], [block]]);
  check(String(wrap) === "wrap\\ me({f()},[a,b])", "constructor escaping");
  class SubBlock extends CSSParserBlock {}
  check(new SubBlock("()", []) instanceof SubBlock, "subclass");
  const name = Object.getOwnPropertyDescriptor(CSSParserFunction.prototype, "name").get;
  check(name.call(foreign) === "f", "foreign brand");
  throws("TypeError", () => name.call(block));
  throws("TypeError", () => CSSParserFunction.prototype.toString.call({}));
  throws("TypeError", () => new CSSParserValue());
  throws("TypeError", () => new CSSParserFunction("x", [[{}]]));
  throws("TypeError", () => new CSSParserBlock("[]", [{}]));
  throws("TypeError", () => CSS.parseValue());
  throws("TypeError", () => CSS.parseValueList(Symbol()));
  for (const text of ["", "a b", "a,b", ")", '"bad\nstring"', "url(a b)"])
    throws("SyntaxError", () => CSS.parseValue(text));
  return "ok";
})()
