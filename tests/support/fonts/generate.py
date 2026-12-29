"""Regenerate the original RingDX test font with fonttools 4.69.1 and brotli 1.2.1."""
from pathlib import Path
from fontTools.fontBuilder import FontBuilder
from fontTools.ttLib import newTable
from fontTools.ttLib.tables._k_e_r_n import KernTable_format_0
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.ttLib.woff2 import WOFF2FlavorData
from fontTools.colorLib.builder import buildCOLR, buildCPAL

out = Path(__file__).resolve().parent
font = FontBuilder(1000, isTTF=True)
letters = "ภาษาไทยทดสอบ"
cmap = {32: "space", 65:"A", 86:"V", 105:"i", 0x0915:"ka", 0x093F:"matra",
        0x1F469:"woman", 0x1F4BB:"laptop", 0x200D:"zwj", 0x2764:"heart", 0xE000:"private"}
for ch in letters:
    cmap[ord(ch)] = "thai%04x" % ord(ch)
names = [".notdef", *cmap.values(), "i.trk", "coder", "heart.emoji", "red", "blue"]
font.setupGlyphOrder(names)
font.setupCharacterMap(cmap, uvs=[(0x2764, 0xFE0F, "heart.emoji")])
glyphs = {}
metrics = {}
for i,name in enumerate(names):
    pen = TTGlyphPen(names)
    if name not in ("space", "zwj"):
        # Opposite columns for COLR layers. Composite outlines exercise transformed WOFF2.
        if name == "coder":
            pen.addComponent("red", (1,0,0,1,0,0))
            pen.addComponent("blue", (1,0,0,1,0,0))
        else:
            x0,x1 = {"blue":(250,500),"red":(0,250)}.get(name,(0,500))
            pen.moveTo((x0,0)); pen.lineTo((x0,700))
            pen.lineTo((x1,700)); pen.lineTo((x1,0)); pen.closePath()
    glyphs[name] = pen.glyph()
    metrics[name] = (0 if name=="zwj" else 501+i, 250 if name=="blue" else 0)
font.setupGlyf(glyphs)
font.setupHorizontalMetrics(metrics)
font.setupHorizontalHeader(ascent=800, descent=-200)
font.setupNameTable({"familyName":"RingDX Probe","styleName":"Regular"})
font.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
font.setupPost()
font.setupMaxp()
addOpenTypeFeaturesFromString(font.font, """
languagesystem DFLT dflt;
languagesystem latn dflt;
languagesystem latn TRK;
languagesystem deva dflt;
languagesystem dev2 dflt;
feature locl { script latn; language TRK; sub i by i.trk; } locl;
feature rlig { sub woman zwj laptop by coder; } rlig;
feature kern { pos A V -48; } kern;
""")
font.font["COLR"] = buildCOLR({g:[("red",0),("blue",1)] for g in ("coder","heart.emoji","woman")})
font.font["CPAL"] = buildCPAL([[(1.,0.,0.,1.),(0.,0.,1.,1.)],[(0.,1.,0.,1.),(1.,1.,0.,1.)]])
# The pair-query API uses the legacy kern table, independently of GPOS.
pair = KernTable_format_0()
pair.version, pair.coverage, pair.kernTable = 0, 1, {("A", "V"): -48}
kern = newTable("kern")
kern.version, kern.kernTables = 0, [pair]
font.font["kern"] = kern
font.font.recalcTimestamp = False
font.font["head"].created = font.font["head"].modified = 3786912000
font.save(out / "probe.ttf")
font.font.flavor = "woff2"
font.font.flavorData = WOFF2FlavorData(transformedTables={"glyf","loca","hmtx"})
font.save(out / "probe.woff2")
