"""Build `RinchFeatureVariations.ttf` for `test_optical_sizing` (rinch #3450).

    uv run --no-project --with fonttools==4.67.0 python -I make_feature_variations_font.py

"Rinch Feature Variations": one `opsz` axis, 8-72, default 8, and a GSUB
feature variation (`rvrn`) that substitutes `a.alt` for `a` from opsz 40 up.
`a` is 500 units wide, `a.alt` 900, on every master; 1000 units per em. A
shape plan built at one optical size must not be reused at a size that
selects the other feature variation record. Made for these tests, no
third-party outlines; same licence as this repository.
"""

import os
import tempfile

from fontTools import varLib
from fontTools.designspaceLib import (
    AxisDescriptor,
    DesignSpaceDocument,
    RuleDescriptor,
    SourceDescriptor,
)
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

FAMILY = "Rinch Feature Variations"
ORDER = [".notdef", "a", "a.alt"]
ADVANCES = {".notdef": 500, "a": 500, "a.alt": 900}


def glyph(width):
    pen = TTGlyphPen(None)
    pen.moveTo((50, 0))
    pen.lineTo((50, 500))
    pen.lineTo((width - 50, 500))
    pen.lineTo((width - 50, 0))
    pen.closePath()
    return pen.glyph()


def master():
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(ORDER)
    fb.setupCharacterMap({ord("a"): "a"})
    fb.setupGlyf({g: glyph(w) for g, w in ADVANCES.items()})
    fb.setupHorizontalMetrics({g: (w, 50) for g, w in ADVANCES.items()})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({"familyName": FAMILY, "styleName": "Regular"})
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupPost()
    return fb.font


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    doc = DesignSpaceDocument()
    axis = AxisDescriptor()
    axis.tag, axis.name = "opsz", "Optical size"
    axis.minimum, axis.default, axis.maximum = 8, 8, 72
    doc.addAxis(axis)
    rule = RuleDescriptor()
    rule.name = "large"
    rule.conditionSets = [[{"name": "Optical size", "minimum": 40, "maximum": 72}]]
    rule.subs = [("a", "a.alt")]
    doc.addRule(rule)
    with tempfile.TemporaryDirectory() as tmp:
        for file, size in (("small.ttf", 8), ("large.ttf", 72)):
            path = os.path.join(tmp, file)
            master().save(path)
            source = SourceDescriptor()
            source.path, source.location = path, {"Optical size": size}
            doc.addSource(source)
        font, _, _ = varLib.build(doc)
    font.save(os.path.join(here, "RinchFeatureVariations.ttf"))


if __name__ == "__main__":
    main()
