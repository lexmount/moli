"""DOM fixtures and path expectations for the single-subtree layout benchmark."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Case:
    markup: str
    setup: str
    edit: str
    read: str
    before: list
    after: list
    baseline_local: bool = False
    candidate_local: bool = True
    scrollbars: bool = False
    candidate_rejection: str | None = None


CSS = """
body { margin: 0 }
#host { position: relative; width: 520px; height: 245px }
.absolute { position: absolute; top: 4px; left: 4px; width: 480px; height: 200px }
.inner { width: 200px; height: 90px }
#second-inner { left: 224px }
.deck { display: flex; flex-wrap: wrap; align-content: start; width: 100%; height: 120px }
.inner .deck { height: 75px }
.chip { flex: none; width: 48px; height: 12px }
#target, #target2 { width: 32px }
.added { width: 83px; height: 16px }
.grid { position: relative; display: grid; width: 420px; height: 80px;
    grid-template-columns: 20px auto 1fr; grid-template-rows: 24px 24px }
.grid #target { grid-column: 2; grid-row: 1; width: 30px }
.grid #added { grid-column: 2; grid-row: 2; width: 65px; height: 12px }
#pin { position: absolute; grid-column: 3 / 4; left: 0; top: 0; width: 5px; height: 5px }
.flow { display: flow-root; overflow: hidden; width: 400px; height: 100px }
#tall { width: 100px; height: 75px }
#text { width: 240px; height: 30px; margin-top: 8px; font: 16px/20px monospace }
.outside { width: 360px; height: 24px; font: 14px/24px monospace }
#outside-grid { display: grid; grid-template-columns: 40px 60px }
"""


def deck(target, count):
    return (
        f'<div class="deck"><div id="{target}" class="chip"></div>'
        + '<div class="chip"></div>' * (count - 1)
        + "</div>"
    )


PANEL = f'<div id="panel" class="absolute">{deck("target", 64)}</div>'
NESTED = (
    '<div id="panel" class="absolute">'
    f'<div class="absolute inner">{deck("target", 32)}</div>'
    f'<div id="second-inner" class="absolute inner">{deck("target2", 32)}</div>'
    "</div>"
)
GRID = (
    '<div id="panel" class="absolute"><div id="grid" class="grid">'
    '<div id="target"></div><div id="pin"></div></div></div>'
)
GRID_READ = (
    "[getComputedStyle(grid).gridTemplateColumns, "
    "pin.getBoundingClientRect().x - grid.getBoundingClientRect().x, "
    "getComputedStyle(outsideGrid).gridTemplateColumns]"
)
CASES = {
    "absolute-existing": Case(
        PANEL,
        "",
        'target.style.width = on ? "47px" : "32px";',
        "[target.offsetWidth, panel.offsetHeight]",
        [32, 200],
        [47, 200],
        baseline_local=True,
    ),
    "root-child-list": Case(
        PANEL,
        'const added = document.createElement("div"); added.className = "added";',
        "if (on) panel.appendChild(added); else added.remove();",
        "[panel.lastElementChild.offsetHeight, panel.offsetHeight]",
        [120, 200],
        [16, 200],
    ),
    "nested-common-root": Case(
        NESTED,
        "",
        'target.style.width = on ? "47px" : "32px"; target2.style.width = on ? "56px" : "32px";',
        "[target.offsetWidth, target2.offsetWidth]",
        [32, 32],
        [47, 56],
    ),
    "grid-track-size": Case(
        GRID,
        "",
        'target.style.width = on ? "65px" : "30px";',
        GRID_READ,
        ["20px 30px 370px", 50, "40px 60px"],
        ["20px 65px 335px", 85, "40px 60px"],
    ),
    "grid-child-list": Case(
        GRID,
        'const added = document.createElement("div"); added.id = "added";',
        "if (on) grid.appendChild(added); else added.remove();",
        GRID_READ,
        ["20px 30px 370px", 50, "40px 60px"],
        ["20px 65px 335px", 85, "40px 60px"],
    ),
    "fixed-flow-root": Case(
        '<div id="panel" class="flow"><div id="tall"></div></div>',
        "",
        'tall.style.height = on ? "145px" : "75px";',
        "[panel.scrollHeight, panel.offsetHeight]",
        [100, 100],
        [145, 100],
        scrollbars=True,
    ),
    "baseline-fallback": Case(
        '<div id="panel" class="flow"><div id="text">Baseline check</div></div>',
        "",
        'text.style.marginTop = on ? "24px" : "8px";',
        "[text.getBoundingClientRect().y - panel.getBoundingClientRect().y, panel.offsetHeight]",
        [8, 100],
        [24, 100],
        candidate_local=False,
        scrollbars=True,
        candidate_rejection="OuterLayoutChanged",
    ),
}


def fixture(case, outside):
    distant_content = "".join(
        f'<div class="outside">Outside item {i:04d} in the document</div>'
        for i in range(outside)
    )
    return (
        f'<!doctype html><meta charset="utf-8"><style>{CSS}</style><body>'
        f'<div id="host">{case.markup}</div>'
        '<div id="outside-grid"><div></div><div></div></div>'
        f"{distant_content}</body>"
    ).encode()


BINDINGS = """const byId = id => document.getElementById(id);
      const panel = byId("panel"), target = byId("target"), target2 = byId("target2");
      const grid = byId("grid"), pin = byId("pin"), outsideGrid = byId("outside-grid");
      const tall = byId("tall"), text = byId("text");"""
