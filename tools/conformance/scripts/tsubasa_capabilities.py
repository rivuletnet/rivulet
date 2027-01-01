"""Compare public Tsubasa specifications with the reviewed client coverage (Python 3.11+).

Run without arguments for Markdown. Exit 0 for a match, 2 for review, 1 for
an incomplete check. To update, inspect the public spec diff and the client
offer paths/tests, then use --snapshot vNNN.NN to regenerate only the JSON
"baseline" object. Review "coverage" separately, including unchanged bit numbers.
"""

from hashlib import sha256
import json
import re
import sys

import upstream

LEDGER = "tools/conformance/tsubasa-capabilities.json"
RAW = "https://raw.githubusercontent.com/AFK-in-RL/tsubasa"
TAG = r"v[0-9]{1,6}\.[0-9]{1,6}"
TITLE = r"# The tsubasa wire protocol, version ([0-9]{1,3})"
HEADER = "| bit | name | meaning |"


def digest(text):
    return sha256(text.encode()).hexdigest()


def bit_numbers(label):
    # The table groups retired bits, including inclusive ranges. Compare by
    # number so a later reuse or a move between rows is visible.
    if len(label) > 512:
        raise ValueError("oversized capability list")
    numbers = []
    for part in re.split("[,;]", label):
        match = re.fullmatch(r"([0-9]{1,2})(?: to ([0-9]{1,2}))?", part.strip())
        if not match:
            raise ValueError("invalid capability number")
        start, end = int(match[1]), int(match[2] or match[1])
        if not start <= end < 64 or len(numbers) + end - start + 1 > 64:
            raise ValueError("invalid capability range")
        numbers.extend(range(start, end + 1))
    return numbers


def expanded(definitions):
    result = {}
    for label, fingerprint in definitions.items():
        if not re.fullmatch(r"[0-9]+(?:,[0-9]+)*", label) or not re.fullmatch("[a-f0-9]{64}", fingerprint):
            raise ValueError("invalid capability fingerprint")
        for bit in bit_numbers(label):
            if bit in result:
                raise ValueError("duplicate bit")
            result[bit] = fingerprint
    if not result:
        raise ValueError("missing capabilities")
    return result


def parse(text):
    lines = text.splitlines()
    versions = [match[1] for line in lines if (match := re.fullmatch(TITLE, line))]
    if len(versions) != 1 or not re.fullmatch(TITLE, lines[0]) or not 1 <= int(versions[0]) <= 255:
        raise ValueError("invalid protocol title")
    wire = int(versions[0])
    marker = f"Version {wire} defines these capabilities:"
    if lines.count(marker) != 1 or lines.count(HEADER) != 1:
        raise ValueError("missing or ambiguous capability table")
    start = lines.index(marker) + 1
    if lines[start:start + 3] != ["", HEADER, "|---|---|---|"]:
        raise ValueError("unexpected capability header")
    # Require the next section. A broken row or a blank line in the middle
    # must not silently turn the rest of the table into removals.
    end = lines.index("### 3.4 No common version", start)
    if lines[end - 1] != "":
        raise ValueError("unexpected capability table boundary")
    definitions = {}
    for row in lines[start + 3:end - 1]:
        cells = [part.strip() for part in row.split("|")]
        if len(cells) != 5 or cells[0] or cells[-1] or not all(cells[1:4]):
            raise ValueError("invalid capability row")
        label = ",".join(map(str, bit_numbers(cells[1])))
        if label in definitions:
            raise ValueError("duplicate capability row")
        definitions[label] = digest(cells[2] + "\n" + cells[3])
    expanded(definitions)
    return {"wire": wire, "sha256": digest(text), "definitions": definitions}


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate ledger key")
    return obj


def load():
    ledger = json.loads(upstream.read(LEDGER), object_pairs_hook=unique)
    base, coverage = ledger["baseline"], ledger["coverage"]
    if (not re.fullmatch(TAG, base["tag"]) or type(base["wire"]) is not int
            or not 1 <= base["wire"] <= 255 or not re.fullmatch("[a-f0-9]{64}", base["sha256"])):
        raise ValueError("invalid baseline")
    expanded(base["definitions"])
    if coverage.keys() != base["definitions"].keys():
        raise ValueError("incomplete coverage")
    for item in coverage.values():
        if item["status"] not in ("按条件声明", "未实现", "对端能力", "已废弃"):
            raise ValueError("invalid coverage state")
        for key in ("name", "scope"):
            value = item[key]
            if not value.strip() or not value.isprintable() or re.search(r"[|`<>@\[\]]", value):
                raise ValueError("invalid coverage text")
        evidence = item["evidence"]
        if not isinstance(evidence, list) or not evidence or not all(
            re.fullmatch(r"[a-z0-9_/]+\.rs", path) for path in evidence
        ):
            raise ValueError("invalid evidence paths")
    return base, coverage


def differences(base, current):
    old, new = expanded(base["definitions"]), expanded(current["definitions"])
    if base["wire"] != current["wire"]:
        yield f"协议版本 {base['wire']} → {current['wire']}"
    if base["sha256"] != current["sha256"]:
        yield ("协议版本未变，规范指纹改变" if base["wire"] == current["wire"] else "规范指纹改变")
    for change, bits in [
        ("新增", new.keys() - old.keys()),
        ("移除", old.keys() - new.keys()),
        ("名称或定义改变", {bit for bit in old.keys() & new.keys() if old[bit] != new[bit]}),
    ]:
        if bits:
            yield f"{change} bit " + ", ".join(map(str, sorted(bits)))


def report(base, coverage):
    print("## Tsubasa 能力检查\n")
    print(f"已审阅基线为 {base['tag']}，协议版本 {base['wire']}，"
          f"PROTOCOL.md SHA-256 为 `{base['sha256']}`。\n")
    failed = review = False
    for ref in (base["tag"], "main", "HEAD"):
        url = f"{RAW}/{ref}/PROTOCOL.md"
        label = f"- [{ref}]({url})"
        try:
            text = upstream.fetch(url)
        except Exception as exc:
            # Never render remote names, descriptions, response bodies or error text.
            print(f"{label} 请求失败（{upstream.error(exc)}）")
            failed = True
            continue
        try:
            current = parse(text)
        except ValueError:
            print(f"{label} 解析失败，请检查规范标题、能力表及下一节标题。")
            failed = True
            continue
        changes = list(differences(base, current))
        if changes:
            review = True
            print(f"{label} **需审阅** · {'，'.join(changes)}。SHA-256 `{current['sha256']}`")
        else:
            print(f"{label} 与基线一致。")
    print("\n指纹覆盖全文，排版变化也会触发审阅。新增或改义的能力尚未评估。\n")
    print("### Rivulet 0.7.0 候选客户端 · 基线覆盖\n")
    print("按条件声明表示客户端在特定配置下提出该位，实际使用还取决于对端。"
          "以下为人工核对的实现和测试位置，本次检查只比较公开规范。\n")
    print("路径相对 `crates/protocols/tsubasa/src/`。"
          "声明入口为 `tunnel.rs`、`tunnel/wire.rs` 和 `tcp.rs`。\n")
    print("|bit|能力|状态|范围与局限|实现或测试|\n|---|---|---|---|---|")
    for bits, item in coverage.items():
        evidence = "、".join(f"`{path}`" for path in item["evidence"])
        print(f"|{bits}|{item['name']}|{item['status']}|{item['scope']}|{evidence}|")
    print("\n`tools/ruler/src/tsubasa/interop.rs` 的可选互通测试覆盖 v314.03、v314.67、v314.72 "
          "官方服务端的 TCP 模式选择、"
          "上传、下载和隧道内 UDP 回显，未逐位验证协商结果。本次未运行互通测试。")
    return 1 if failed else 2 if review else 0


def main(args):
    if args:
        if len(args) != 2 or args[0] != "--snapshot" or not re.fullmatch(TAG, args[1]):
            print(__doc__, file=sys.stderr)
            return 1
        try:
            tag = args[1]
            spec = parse(upstream.fetch(f"{RAW}/{tag}/PROTOCOL.md"))
        except Exception as exc:
            print(f"规范快照生成失败（{upstream.error(exc)}）", file=sys.stderr)
            return 1
        print(json.dumps({"tag": tag, **spec}, indent=2))
        return 0
    try:
        base, coverage = load()
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        print(f"## Tsubasa 能力检查失败\n\n请检查 `{LEDGER}` 的格式、指纹和覆盖项。")
        return 1
    return report(base, coverage)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
