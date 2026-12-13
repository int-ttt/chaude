#!/usr/bin/env python3
"""Build a one-line-per-symbol index of source files under crates/ for reuse lookups.

Output (notes/index/code.txt), one line per symbol:
  path:line module::Owner.name(sig) — doc or ? [env: X,..] [lit: "..",..] #<8-hex body hash>

Backend, chosen per run:
  - universal-ctags, when `ctags` on PATH answers --version with "Universal Ctags" (all languages).
  - built-in fallback: Rust line scanner (items, impl methods, pub struct fields);
    other languages use a regex table per extension (rs py js java go c cs swift rb php).
Doc = comment block right above, else Python docstring right below, else ?.
Incremental: notes/index/.cache.json keeps per-file sha1 and lines; --update re-indexes
changed files only. Items inside function bodies are skipped. Nothing is installed.

Usage:
  python3 scripts/code-index.py           full rebuild of notes/index/code.txt
  python3 scripts/code-index.py --update  re-index changed files only
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = os.path.join(ROOT, "notes", "index")
OUT = os.path.join(OUT_DIR, "code.txt")
CACHE = os.path.join(OUT_DIR, ".cache.json")
SCAN_ROOTS = ["crates"]
SKIP_DIRS = {"target", ".git", "node_modules"}
EXT_LANG = {".rs": "rs", ".py": "py", ".js": "js", ".jsx": "js", ".ts": "js", ".tsx": "js",
            ".java": "java", ".kt": "java", ".go": "go", ".c": "c", ".h": "c", ".cc": "c",
            ".cpp": "c", ".hpp": "c", ".cs": "cs", ".swift": "swift", ".rb": "rb", ".php": "php"}
BRACE = {"js", "java", "go", "c", "cs", "swift", "php"}
CONTAINERS = {"class", "struct", "interface", "type", "enum", "module"}
FN_KINDS = {"function", "method"}
CTAGS_SKIP = {"local", "parameter", "import", "include", "package"}
KEYWORDS = {"if", "for", "while", "switch", "catch", "return", "new", "else", "throw", "do",
            "try", "sizeof", "synchronized", "function"}

VIS = r"(?:pub(?:\([^)]*\))?\s+)?"
RE_FN = re.compile(r"^\s*" + VIS + r"(?:default\s+)?(?:const\s+|async\s+|unsafe\s+|extern\s+(?:\"[^\"]*\"\s+)?)*fn\s+(\w+)")
RE_TYPE = re.compile(r"^\s*" + VIS + r"(struct|enum|trait|union)\s+(\w+)")
RE_CONST = re.compile(r"^\s*" + VIS + r"(?:const|static)\s+(?:mut\s+)?(\w+)\s*:\s*([^=;]+?)\s*[=;]")
RE_MOD = re.compile(r"^\s*" + VIS + r"mod\s+(\w+)\s*\{")
RE_IMPL = re.compile(r"^\s*(?:unsafe\s+)?impl\b(.*)\{")
RE_FIELD = re.compile(r"^\s*pub(?:\([^)]*\))?\s+(\w+)\s*:\s*(.+?),?\s*$")
RE_ENV = re.compile(r"env::var(?:_os)?\(\s*\"([A-Za-z0-9_]+)\"")
RE_LIT = re.compile(r"\"((?:\\.|[^\"\\]){1,80})\"")
RE_RAW = re.compile(r"\br(#*)\".*?\"\1")
RE_STR = re.compile(r"\"(?:\\.|[^\"\\])*\"")
RE_CHR = re.compile(r"'(?:\\.|[^'\\])'")
RE_UPPER = re.compile(r"^[A-Z][A-Z0-9_]{2,}$")
RE_NOTABLE = re.compile(r"jetbrains|xterm|jediterm", re.I)
RE_ATTR = re.compile(r"^\s*#[\[!]")
RE_DOC = re.compile(r"^\s*///")

ENV_RES = {
    "rs": RE_ENV,
    "py": re.compile(r"os\.(?:environ(?:\.get)?\s*[\[(]|getenv\s*\()\s*[\"'](\w+)"),
    "js": re.compile(r"process\.env(?:\.(\w+)|\[\s*[\"'](\w+)[\"']\s*\])"),
    "java": re.compile(r"System\.getenv\(\s*\"(\w+)\""),
    "go": re.compile(r"os\.(?:Getenv|LookupEnv)\(\s*\"(\w+)\""),
    "c": re.compile(r"getenv\(\s*\"(\w+)\""),
    "cs": re.compile(r"Environment\.GetEnvironmentVariable\(\s*\"(\w+)\""),
    "swift": re.compile(r"environment\[\s*\"(\w+)\""),
    "rb": re.compile(r"ENV(?:\[|\.fetch\()\s*['\"](\w+)"),
    "php": re.compile(r"(?:getenv\(|\$_ENV\[)\s*['\"](\w+)"),
}

# (kind, regex). Group "name" is the symbol; matches are applied to raw lines.
GENERIC_RULES = {
    "py": [
        ("class", r"^\s*class\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:async\s+)?def\s+(?P<name>\w+)"),
    ],
    "js": [
        ("class", r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+(?P<name>\w+)"),
        ("type", r"^\s*(?:export\s+)?(?:interface|type|enum)\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\b\s*\*?\s*(?P<name>\w+)"),
        ("const", r"^\s*(?:export\s+)?(?:const|let|var)\s+(?P<name>\w+)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:\(|function\b|\w+\s*=>)"),
        ("method", r"^\s+(?:(?:static|async|get|set|public|private|protected)\s+)*(?P<name>\w+)\s*\([^;]*\)\s*(?::\s*[^{;]+)?\{\s*$"),
    ],
    "java": [
        ("class", r"^\s*(?:@\w+\s+)*(?:(?:public|private|protected|internal|abstract|final|static|sealed|open|data)\s+)*(?:class|interface|enum|record|object|struct)\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:@\w+\s+)*(?:(?:public|private|protected|internal|static|final|abstract|override|suspend|synchronized|open|default)\s+)*(?:fun\s+)?(?:<[^>]*>\s*)?(?:[\w.<>\[\]?,]+\s+)?(?P<name>\w+)\s*\([^;]*$"),
    ],
    "go": [
        ("function", r"^func\s+(?:\([^)]*\)\s*)?(?P<name>\w+)"),
        ("type", r"^type\s+(?P<name>\w+)\s+(?:struct|interface)\b"),
        ("const", r"^(?:const|var)\s+(?P<name>\w+)\b"),
    ],
    "c": [
        ("struct", r"^\s*(?:typedef\s+)?(?:struct|class|enum|union)\s+(?P<name>\w+)\s*(?:\{|$|:)"),
        ("function", r"^(?:static\s+|inline\s+|extern\s+|virtual\s+)*[\w\s\*&:<>,~]*?[\s\*&](?P<name>~?[A-Za-z_]\w*(?:::~?\w+)?)\s*\([^;]*$"),
    ],
    "cs": [
        ("class", r"^\s*(?:(?:public|private|protected|internal|static|abstract|sealed|partial|readonly|record)\s+)*(?:class|interface|struct|enum|record)\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:(?:public|private|protected|internal|static|virtual|override|async|abstract|sealed|extern|unsafe|new|partial)\s+)*[\w<>\[\],.?]+\s+(?P<name>\w+)\s*\([^;]*$"),
    ],
    "swift": [
        ("type", r"^\s*(?:(?:public|private|internal|fileprivate|open|final|static)\s+)*(?:class|struct|enum|protocol|extension|actor)\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:(?:public|private|internal|fileprivate|open|final|static|override|mutating)\s+)*func\s+(?P<name>\w+)"),
    ],
    "rb": [
        ("class", r"^\s*(?:class|module)\s+(?P<name>[\w:]+)"),
        ("function", r"^\s*def\s+(?:self\.)?(?P<name>[\w?!=]+)"),
    ],
    "php": [
        ("class", r"^\s*(?:(?:abstract|final)\s+)?(?:class|interface|trait|enum)\s+(?P<name>\w+)"),
        ("function", r"^\s*(?:(?:public|private|protected|static|final|abstract)\s+)*function\s+&?(?P<name>\w+)"),
    ],
}
GENERIC = {lang: [(kind, re.compile(rx)) for kind, rx in rules] for lang, rules in GENERIC_RULES.items()}


def strip_code(line):
    s = RE_RAW.sub('""', line)
    s = RE_STR.sub('""', s)
    s = RE_CHR.sub("''", s)
    return s.split("//", 1)[0]


def block_end(S, i):
    """Last line index of the brace block/item starting at line i (fallback i)."""
    depth = 0
    seen = False
    for j in range(i, min(len(S), i + 2000)):
        for ch in S[j]:
            if ch == "{":
                depth += 1
                seen = True
            elif ch == "}":
                depth -= 1
        if seen and depth <= 0:
            return j
        if not seen and S[j].rstrip().endswith(";"):
            return j
        if not seen and j - i > 12:
            return i
    return i


def indent_end(R, i, ruby=False):
    """Last line index of an indentation-based block (Python, Ruby `end`)."""
    ind = len(R[i]) - len(R[i].lstrip())
    last = i
    for j in range(i + 1, min(len(R), i + 2000)):
        s = R[j].strip()
        if not s:
            continue
        cur = len(R[j]) - len(R[j].lstrip())
        if cur <= ind:
            if ruby and s == "end" and cur == ind:
                last = j
            break
        last = j
    return last


def file_module(rel):
    parts = rel.split("/")
    if parts[0] == "crates" and len(parts) > 3:
        crate, rest = parts[1].replace("chaude-", ""), parts[3:]  # crates/<crate>/<src|tests|web>/...
    else:
        crate, rest = parts[0], parts[1:]
    if rest:
        last = os.path.splitext(rest[-1])[0]
        rest = rest[:-1] + ([] if last in ("mod", "lib", "main", "index", "__init__") else [last])
    return "::".join([crate] + rest)


def read_lines(rel):
    with open(os.path.join(ROOT, rel), encoding="utf-8", errors="replace") as f:
        return f.read().split("\n")


def doc_above(R, i):
    """Rust: first /// line of the doc block above item i."""
    j = i - 1
    while j >= 0 and RE_ATTR.match(R[j]):
        j -= 1
    block = []
    while j >= 0 and RE_DOC.match(R[j]):
        block.append(R[j].strip()[3:].strip())
        j -= 1
    texts = [t for t in reversed(block) if t]
    if texts:
        return texts[0][:100]
    return None


def inner_doc(R, i, end):
    for j in range(i + 1, min(end, i + 4) + 1):
        if R[j].strip().startswith("//!"):
            return R[j].strip()[3:].strip()[:100] or None
    return None


def is_comment(s, lang):
    if s.startswith(("//", "/*", "*")):
        return True
    return lang in ("py", "rb", "php") and s.startswith("#") and not s.startswith("#[")


def doc_generic_above(lang, R, i):
    """Topmost non-empty line of the comment block above item i (decorators skipped)."""
    j = i - 1
    while j >= 0 and R[j].strip().startswith("@"):
        j -= 1
    block = []
    while j >= 0 and is_comment(R[j].strip(), lang):
        block.append(R[j].strip())
        j -= 1
    for s in reversed(block):
        text = re.sub(r"^(?:/\*\*?|\*/?|//+|#)\s*|\s*\*/$", "", s).strip()
        if text:
            return text[:100]
    return None


def doc_py_below(R, i):
    """Python docstring: first string literal line after the signature colon."""
    k = i
    while k < min(len(R), i + 8) and not R[k].rstrip().endswith(":"):
        k += 1
    j = k + 1
    while j < min(len(R), k + 3) and not R[j].strip():
        j += 1
    if j >= len(R):
        return None
    s = R[j].strip()
    q = s[:3]
    if q not in ('"""', "'''"):
        return None
    text = s[3:].split(q, 1)[0].strip()
    m = j
    while not text and m + 1 < len(R) and m - j < 3:
        m += 1
        text = R[m].strip().split(q, 1)[0].strip()
    return text[:100] or None


def doc_for(lang, R, i, end):
    if lang == "rs":
        doc = doc_above(R, i) or inner_doc(R, i, end)
    else:
        doc = doc_generic_above(lang, R, i)
        if not doc and lang == "py":
            doc = doc_py_below(R, i)
    return doc or "?"


def body_tags(R, i, end, lang="rs"):
    body = "\n".join(R[i:end + 1])
    envs = []
    rx = ENV_RES.get(lang)
    for m in (rx.finditer(body) if rx else []):
        name = next(g for g in m.groups() if g)
        if name not in envs:
            envs.append(name)
    lits = []
    for m in RE_LIT.finditer(body):
        lit = m.group(1).replace('\\"', "'")
        if (RE_UPPER.match(lit) or RE_NOTABLE.search(lit)) and lit not in lits:
            lits.append(lit)
        if len(lits) == 3:
            break
    tags = ""
    if envs:
        tags += " [env: " + ",".join(envs) + "]"
    if lits:
        tags += " [lit: " + ",".join('"%s"' % l[:40] for l in lits) + "]"
    return tags


def body_hash(R, i, end):
    text = "\n".join(re.sub(r"\s+", " ", R[j].strip()) for j in range(i, end + 1))
    return hashlib.sha1(text.encode("utf-8")).hexdigest()[:8]


def make_line(rel, lang, R, i, end, qual, sig):
    return "%s:%d %s%s — %s%s #%s" % (rel, i + 1, qual, sig, doc_for(lang, R, i, end),
                                     body_tags(R, i, end, lang), body_hash(R, i, end))


def scan(path, rel):
    """Built-in Rust scanner (v1): items, impl/trait methods, pub struct fields."""
    with open(path, encoding="utf-8", errors="replace") as f:
        R = f.read().split("\n")
    S = [strip_code(l) for l in R]
    D = []
    d = 0
    for s in S:
        D.append(d)
        d += s.count("{") - s.count("}")
    base_mod = file_module(rel)
    out = []
    stack = []  # dicts: end, kind, name, pub, inside

    def record(i, qual, sig, end):
        out.append(make_line(rel, "rs", R, i, end, qual, sig))

    def push(i, kind, name, pub=False):
        end = block_end(S, i)
        if not any("{" in S[j] for j in range(i, end + 1)):
            return
        k = i
        while "{" not in S[k]:
            k += 1
        stack.append(dict(end=end, kind=kind, name=name, pub=pub, inside=D[k] + 1))

    for i, line in enumerate(R):
        while stack and stack[-1]["end"] < i:
            stack.pop()
        if any(e["kind"] == "fn" for e in stack):
            continue
        mods = [e["name"] for e in stack if e["kind"] == "mod"]
        prefix = "::".join([base_mod] + mods)
        top = stack[-1] if stack else None
        s = S[i]
        if top and top["kind"] == "struct" and top["pub"] and D[i] == top["inside"]:
            m = RE_FIELD.match(R[i])
            if m and not R[i].strip().startswith("//"):
                record(i, "%s::%s.%s" % (prefix, top["name"], m.group(1)),
                       ": " + m.group(2).strip()[:120], i)
                continue
        if top and top["kind"] == "struct":
            continue
        m = RE_IMPL.match(s)
        if m:
            header = m.group(1)
            if " for " in header:
                header = header.split(" for ", 1)[1]
            header = re.sub(r"^\s*<[^>]*>\s*", "", header.strip())
            nm = re.match(r"[A-Za-z_]\w*", header)
            if nm:
                push(i, "impl", nm.group(0))
            continue
        m = RE_MOD.match(s)
        if m:
            push(i, "mod", m.group(1))
            continue
        m = RE_TYPE.match(s)
        if m:
            kind, name = m.group(1), m.group(2)
            record(i, "%s::%s" % (prefix, name), "", block_end(S, i))
            if kind in ("struct", "enum", "trait", "union"):
                push(i, "struct" if kind == "struct" else kind, name,
                     pub=bool(re.match(r"^\s*pub", s)))
            continue
        m = RE_FN.match(s)
        if m:
            sig_lines = []
            j = i
            while j < len(S) and j - i < 8:
                sig_lines.append(S[j])
                if "{" in S[j] or S[j].rstrip().endswith(";"):
                    break
                j += 1
            joined = " ".join(x.strip() for x in sig_lines)
            p = joined.find("(")
            sig = ""
            if p >= 0:
                tail = joined[p:]
                cut = re.search(r"\s*(\{|;|\bwhere\b)", tail)
                sig = (tail[:cut.start()] if cut else tail).strip()[:160]
            name = m.group(1)
            owner = ""
            if top and top["kind"] in ("impl", "trait"):
                owner = "%s." % top["name"]
            end = block_end(S, i)
            record(i, "%s::%s%s" % (prefix, owner, name), sig, end)
            if any("{" in S[k] for k in range(i, end + 1)) and not (
                    top and top["kind"] == "trait" and ";" in S[end]):
                push(i, "fn", name)
            continue
        m = RE_CONST.match(s)
        if m:
            record(i, "%s::%s" % (prefix, m.group(1)), ": " + m.group(2).strip()[:120], i)
    return out


def match_generic(lang, line):
    for kind, rx in GENERIC[lang]:
        m = rx.match(line)
        if m and m.group("name") not in KEYWORDS:
            return kind, m
    return None


def generic_sig(kind, line):
    if kind not in FN_KINDS:
        return ""
    p = line.find("(")
    if p < 0:
        return ""
    return line[p:].rstrip().rstrip("{:").rstrip()[:160]


def generic_lines(rel):
    """Built-in regex table for non-Rust languages (one entry per matched definition)."""
    lang = EXT_LANG[os.path.splitext(rel)[1]]
    R = read_lines(rel)
    S = [strip_code(l) for l in R] if lang in BRACE else R
    prefix = file_module(rel)
    out = []
    stack = []  # (end, name) of enclosing containers
    skip_end = -1
    for i, line in enumerate(R):
        while stack and stack[-1][0] < i:
            stack.pop()
        if i <= skip_end:
            continue
        hit = match_generic(lang, line)
        if not hit:
            continue
        kind, m = hit
        name = m.group("name")
        end = block_end(S, i) if lang in BRACE else indent_end(R, i, lang == "rb")
        owner = stack[-1][1] + "." if stack else ""
        out.append(make_line(rel, lang, R, i, end, "%s::%s%s" % (prefix, owner, name),
                             generic_sig(kind, line)))
        if kind in FN_KINDS and end > i:
            skip_end = end
        elif kind in CONTAINERS and end > i:
            stack.append((end, name))
    return out


def ctags_available():
    exe = shutil.which("ctags")
    if not exe:
        return None
    try:
        proc = subprocess.run([exe, "--version"], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        return None
    return exe if "Universal Ctags" in proc.stdout else None


def ctags_lines(rel, tags):
    lang = EXT_LANG[os.path.splitext(rel)[1]]
    R = read_lines(rel)
    out = []
    for t in sorted(tags, key=lambda t: int(t.get("line", 0))):
        kind = t.get("kind", "")
        name = t.get("name", "")
        if not name or kind in CTAGS_SKIP or t.get("scopeKind") in FN_KINDS:
            continue
        i = int(t.get("line", 1)) - 1
        if i < 0 or i >= len(R):
            continue
        end = max(i, int(t.get("end", t.get("line", 1))) - 1)
        owner = t.get("scope")
        owner = owner + "." if owner else ""
        if kind in FN_KINDS:
            sig = (t.get("signature") or "")[:160]
        elif t.get("typeref"):
            sig = ": " + t["typeref"].split(":", 1)[-1][:120]
        else:
            sig = ""
        out.append(make_line(rel, lang, R, i, end, "%s::%s%s" % (file_module(rel), owner, name), sig))
    return out


def ctags_index(exe, rels):
    proc = subprocess.run(
        [exe, "--output-format=json", "--fields=+nKSsZe", "-f", "-", "-L", "-"],
        input="\n".join(rels) + "\n", capture_output=True, text=True, cwd=ROOT)
    if proc.returncode != 0:
        raise RuntimeError("ctags failed: " + proc.stderr.strip()[-300:])
    per = {}
    for raw in proc.stdout.splitlines():
        try:
            t = json.loads(raw)
        except ValueError:
            continue
        if t.get("_type") == "tag" and "path" in t:
            per.setdefault(t["path"], []).append(t)
    return {rel: ctags_lines(rel, per.get(rel, [])) for rel in rels}


def index_files(rels, exe):
    if not rels:
        return {}
    if exe:
        return ctags_index(exe, rels)
    out = {}
    for rel in rels:
        if EXT_LANG[os.path.splitext(rel)[1]] == "rs":
            out[rel] = scan(os.path.join(ROOT, rel), rel)
        else:
            out[rel] = generic_lines(rel)
    return out


def source_files():
    found = []
    for root in SCAN_ROOTS:
        for dp, dn, fn in os.walk(os.path.join(ROOT, root)):
            dn[:] = sorted(d for d in dn if d not in SKIP_DIRS)
            for f in fn:
                if os.path.splitext(f)[1] in EXT_LANG:
                    found.append(os.path.relpath(os.path.join(dp, f), ROOT).replace(os.sep, "/"))
    return sorted(set(found))


def sha1_file(rel):
    with open(os.path.join(ROOT, rel), "rb") as f:
        return hashlib.sha1(f.read()).hexdigest()


def load_cache():
    try:
        with open(CACHE, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def main(argv):
    if any(a != "--update" for a in argv):
        sys.stderr.write(__doc__)
        return 2
    update = "--update" in argv
    t0 = time.time()
    exe = ctags_available()
    backend = "universal-ctags" if exe else "builtin"
    rels = source_files()
    sha = {rel: sha1_file(rel) for rel in rels}
    cache = load_cache() if update else {}
    cached = cache.get("files", {}) if cache.get("backend") == backend else {}
    todo = [rel for rel in rels if cached.get(rel, {}).get("sha1") != sha[rel]]
    fresh = index_files(todo, exe)
    files = {}
    for rel in rels:
        if rel in fresh:
            files[rel] = {"sha1": sha[rel], "lines": fresh[rel]}
        else:
            files[rel] = cached[rel]
    lines = [line for rel in rels for line in files[rel]["lines"]]
    os.makedirs(OUT_DIR, exist_ok=True)
    with open(OUT, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    with open(CACHE, "w", encoding="utf-8") as f:
        json.dump({"backend": backend, "files": files}, f)
    print("wrote notes/index/code.txt: %d lines, %d files; re-indexed %d, unchanged %d; backend %s; %.2fs" % (
        len(lines), len(rels), len(todo), len(rels) - len(todo), backend, time.time() - t0))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
