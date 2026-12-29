# /// script
# requires-python = ">=3.10"
# dependencies = ["fonttools==4.59.0"]
# ///

"""Generate deterministic proportional and vertical OpenType layout fixtures."""

from pathlib import Path

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

FIXTURES = Path(__file__).resolve().parents[1] / "moli-layout/tests/fixtures"
UNIX_EPOCH = 2_082_844_800


def glyph(rect):
    pen = TTGlyphPen(None)
    if rect is not None:
        left, bottom, right, top = rect
        pen.moveTo((left, bottom))
        pen.lineTo((right, bottom))
        pen.lineTo((right, top))
        pen.lineTo((left, top))
        pen.closePath()
    return pen.glyph()


def build_font(filename, family, vertical):
    builder = FontBuilder(1000, isTTF=True)
    shapes = {
        ".notdef": None,
        "space": None,
        "i": (20, 0, 200, 720),
        "W": (40, 0, 900, 700),
        "comma": (80, 50, 300, 250),
        "comma.vert": (680, 400, 900, 640),
    }
    builder.setupGlyphOrder(list(shapes))
    builder.setupCharacterMap({0x20: "space", 0x69: "i", 0x57: "W", 0x3001: "comma"})
    builder.setupGlyf({name: glyph(rect) for name, rect in shapes.items()})
    advances = {"space": 300, "i": 220, "W": 940}
    builder.setupHorizontalMetrics(
        {name: (advances.get(name, 1000), rect[0] if rect else 0) for name, rect in shapes.items()}
    )
    builder.setupHorizontalHeader(ascent=950, descent=-250, lineGap=0)
    builder.setupNameTable(
        {
            "familyName": family,
            "styleName": "Regular",
            "uniqueFontIdentifier": family + " Regular 1.0",
            "fullName": family + " Regular",
            "psName": family.replace(" ", "") + "-Regular",
            "version": "Version 1.000",
        }
    )
    builder.setupOS2(
        sTypoAscender=950, sTypoDescender=-250, usWinAscent=950, usWinDescent=250
    )
    builder.setupPost()
    if vertical:
        builder.setupVerticalMetrics(
            {name: (1000, 140) for name in shapes} | {"comma.vert": (1250, 180)}
        )
        builder.setupVerticalHeader(ascent=500, descent=-500, lineGap=0)
        addOpenTypeFeaturesFromString(
            builder.font, "languagesystem DFLT dflt; feature vert { sub comma by comma.vert; } vert;"
        )
    builder.setupHead(created=UNIX_EPOCH, modified=UNIX_EPOCH)
    builder.font.recalcTimestamp = False
    builder.save(FIXTURES / filename)


build_font("moli-upright-proportional.ttf", "Moli Upright Proportional", False)
build_font("moli-vertical.ttf", "Moli Vertical", True)
