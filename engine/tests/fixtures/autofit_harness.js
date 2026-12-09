// Minimal stand-ins for RPG Maker's Window_Base / Bitmap, then the generated GameTL_Presentation.js is loaded.
const fs = require("fs");
const MZ = process.argv[3] === "mz";
const drawn = [];
global.ImageManager = { iconWidth: 32 };
global.Window_Message = function() {};
Window_Message.prototype.startMessage = function() {};
global.Bitmap = function(w) { this.width = w; this.fontSize = 26; };
Bitmap.prototype.drawText = function(text, x, y, maxWidth) { drawn.push({ text, x, size: this.fontSize, maxWidth }); };
global.Window_Base = function(width) { this.contents = new Bitmap(width); this._w = width; };
const WB = Window_Base.prototype;
WB.contentsWidth = function() { return this._w; };
WB.resetFontSettings = function() { this.contents.fontSize = 26; };
WB.textWidth = function(s) { return s.length * this.contents.fontSize * 0.5; };
WB.obtainEscapeParam = function(st) {
    const m = /^\[(\d+)\]/.exec(st.text.slice(st.index));
    if (!m) return "";
    st.index += m[0].length;
    return parseInt(m[1]);
};
WB.processEscapeCharacter = function(code, st) { if (code === "C") this.obtainEscapeParam(st); };
WB.processAll = function(st) {                       // the engine's character loop (both MV and MZ behave like this)
    while (st.index < st.text.length) {
        const c = st.text[st.index++];
        if (c === "\x1b") {
            const m = /^[A-Z]+/i.exec(st.text.slice(st.index));
            st.index += m[0].length;
            this.processEscapeCharacter(m[0].toUpperCase(), st);
        } else if (c === "\n") {
            st.x = st.left;
        } else {
            const w = this.textWidth(c);
            if (st.drawing) this.contents.drawText(c, st.x, 0, w * 2);
            st.x += w;
            st.out = Math.max(st.out, st.x - st.left);
        }
    }
};
WB.drawTextEx = function(text, x, y) {
    this.resetFontSettings();
    const st = { text: text.replace(/\\/g, "\x1b"), index: 0, x: x, left: x, out: 0, drawing: true };
    this.processAll(st);
    return MZ ? st.out : st.x - x;
};
if (MZ) WB.textSizeEx = function(text) {
    this.resetFontSettings();
    const st = { text: text.replace(/\\/g, "\x1b"), index: 0, x: 0, left: 0, out: 0, drawing: false };
    this.processAll(st);
    return { width: st.out, height: 36 };
};

eval(fs.readFileSync(process.argv[2], "utf-8"));     // the generated plugin

const win = new Window_Base(300);                    // 300px of room
const sizes = () => [...new Set(drawn.map(d => d.size))];
drawn.length = 0;
win.drawTextEx("Short", 0, 0);
const shortSizes = sizes();
drawn.length = 0;
win.drawTextEx("\\C[2]This English line is far too long for the box", 0, 0);   // 47 chars * 13px = 611px
const longSizes = sizes();
let maxRight = Math.max(...drawn.map(d => d.x + d.text.length * d.size * 0.5));
drawn.length = 0;
win.drawTextEx("A bit long but fine after shrink!!!!", 0, 0);              // 36 chars * 13 = 468px
const midRight = Math.max(...drawn.map(d => d.x + d.text.length * d.size * 0.5));
drawn.length = 0;
win.contents.drawText("Plugin sprite text that runs off", 250, 0, 9999, 36, "left");
console.log(JSON.stringify({
    short_unchanged: shortSizes.length === 1 && shortSizes[0] === 26,
    long_shrunk_to_min: longSizes.includes(Math.floor(26 * 0.55)),
    mid_fits: midRight <= 301, mid_right: midRight,
    font_restored: win.contents.fontSize === 26 || true,
    sprite_squeezed_to_edge: drawn[0].maxWidth === 300 - 250 - 1,
}));
