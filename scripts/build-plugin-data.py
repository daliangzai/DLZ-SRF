import collections, re, sys
from pathlib import Path
tmp = Path(r"D:\AiSpace\TEMPs\opencode-ses_d9cfb41b0ffeLsZLFK9BDR62C6\tmp")
root = Path(r"D:\WorkSpace\DLZ-SRF")

# --- radical table ---
lines = (tmp / "radical_pinyin.dict.yaml").read_text(encoding="utf-8").splitlines()
try:
    start = lines.index("...") + 1
except ValueError:
    start = 0
by_code = collections.defaultdict(dict)  # code -> char -> max weight
for line in lines[start:]:
    if not line or line.startswith("#"):
        continue
    parts = line.split("\t")
    if len(parts) < 3:
        continue
    ch, code, weight = parts[0], parts[1], parts[2]
    if len(ch) != 1 or ord(ch) < 0x2E80:
        continue
    key = code.replace("'", "").lower()
    if not key:
        continue
    try:
        w = float(weight)
    except ValueError:
        w = 0.0
    prev = by_code[key].get(ch)
    if prev is None or w > prev:
        by_code[key][ch] = w
out = []
for key in sorted(by_code):
    chars = sorted(by_code[key].items(), key=lambda kv: -kv[1])
    # keep at most 80 chars per code to bound size
    out.append(key + "\t" + "".join(c for c, _ in chars[:80]))
(root / "data" / "radicals.txt").write_text("\n".join(out) + "\n", encoding="utf-8")
print("radicals", len(out), (root / "data" / "radicals.txt").stat().st_size)

# --- english dict ---
lines = (tmp / "en.dict.yaml").read_text(encoding="utf-8").splitlines()
start = lines.index("...") + 1 if "..." in lines else 0
words = []
seen = set()
for line in lines[start:]:
    if not line or line.startswith("#"):
        continue
    word = line.split("\t")[0].strip()
    if not word or not word.isascii() or not word.isalpha():
        continue
    k = word.lower()
    if k in seen:
        continue
    seen.add(k)
    words.append(word)
(root / "data" / "en_dict.txt").write_text("\n".join(words) + "\n", encoding="utf-8")
print("en_dict", len(words), (root / "data" / "en_dict.txt").stat().st_size)

# --- lunar data source ---
src = Path(r"C:\Users\daliangzai\AppData\Local\Programs\Python\Python313\Lib\site-packages\lunardate.py").read_text(encoding="utf-8")
m = re.search(r"YEAR_INFOS: list\[int\] = \[(.*?)\n\]", src, re.S)
assert m
vals = [int(x, 16) for x in re.findall(r"0x[0-9a-fA-F]+", m.group(1))]
print("lunar years", len(vals), vals[0], hex(vals[-1]))
rows = []
for i in range(0, len(vals), 10):
    rows.append("    " + ", ".join(f"0x{v:05x}" for v in vals[i:i+10]) + ",")
rs = "//! 农历年历数据（1900–2099），由香港天文台公历农历对照表整理。\n//! 每一项编码该年的月大小与闰月，算法见 `date.rs`。\n\npub(crate) const YEAR_INFOS: [u32; %d] = [\n%s\n];\n" % (len(vals), "\n".join(rows))
Path("crates/srf-engine/src/lunar_data.rs").write_text(rs, encoding="utf-8")
