"""Compare local Synapse manifests with the catalog and, optionally, a prior capture."""

import argparse
import hashlib
import json
import re
import stat
from collections import defaultdict
from pathlib import Path

DEVICES = Path(__file__).resolve().parents[1] / "devices"
IDS = ("productId", "wiredId", "bleId", "dongleId", "xBoxId", "psModeIds", "monitorPortIds")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def number(value, low=0):
    require(type(value) is int and low <= value <= 65535, "invalid numeric device field")
    return value


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        # Some vendor files repeat an identical layout. Never pick between conflicting copies.
        for key, value in pairs:
            require(digest(result[key]) == digest(value), "conflicting field in JSON")
    return result


def load(root, relative, *, index=False):
    # Only fixed names and validated integers from the dashboard form paths.
    path = root / relative
    require(path.resolve().is_relative_to(root), f"{relative} escapes capture")
    try:
        info = path.stat()
    except FileNotFoundError:
        if not index:
            return None
        raise
    require(stat.S_ISREG(info.st_mode), f"expected a file at {relative}")
    limit = 32 * 1024 * 1024
    require(info.st_size <= limit, f"oversize file at {relative}")
    with path.open("rb") as source:
        data = source.read(limit + 1)
    require(len(data) <= limit, f"oversize file at {relative}")
    try:
        doc = json.loads(data, object_pairs_hook=unique_object)
    except (ValueError, RecursionError) as e:
        raise ValueError(f"invalid JSON at {relative}") from e
    require(isinstance(doc, list if index else dict), f"unexpected JSON at {relative}")
    return doc


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, allow_nan=False).encode()).hexdigest()


def rows(path):
    for line in path.read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            yield line.split("\t")


def inventory(devices):
    catalog = {int(pid, 16): (int(model, 16), variant)
               for pid, model, variant, *_ in rows(devices / "catalog.tsv")}
    frames = {}
    for labels, transport, height, width, *_ in rows(devices / "leds.tsv"):
        if transport == "frame":
            for label in labels.split(","):
                pid, layout = label.split(".")
                frames[int(pid, 16), int(layout)] = (int(height), int(width))
    return catalog, frames


def dashboard(root):
    models = {}
    owners = defaultdict(set)
    for row in load(root, "dashboard/AvailableDevices.json", index=True):
        require(isinstance(row, dict), "expected a product")
        model = number(row["productId"], 1)
        require(model not in models, f"duplicate product {model:04X}")
        models[model] = defaultdict(set)
        for key in IDS:
            values = row.get(key, [])
            for pid in values if isinstance(values, list) else [values]:
                models[model][number(pid, 1)].add(key)
                owners[pid].add(model)
    require(models, "empty dashboard")
    return models, owners


def middleware(doc, model, guides):
    fw = doc.get("latestFirmwareInfo") or {}
    resources = doc.get("resourceManifest") or {}
    require(isinstance(fw, dict) and isinstance(resources, dict), "invalid product metadata")
    guide = fw.get("guide", "")
    require(isinstance(guide, str), "invalid guide")
    if guide.strip():
        guides[guide.strip()].add(model)
    files = []
    for item in resources.get("resources", []):
        sha = item["sha256"]
        require(re.fullmatch("[a-fA-F0-9]{64}", sha), "invalid resource checksum")
        size = item["size"]
        require(type(size) is int and size > 0, "invalid resource size")
        files.append((digest(item["url"]), sha.lower(), size))
    editions = sorted(number(e) for e in doc.get("editionId", [0]))
    require(len(editions) <= 256 and len(set(editions)) == len(editions), "invalid editions")
    return editions, {"firmware": digest(fw), "resources": digest(sorted(files)),
                      "editions": editions, "version": digest(doc.get("version"))}


def lighting(root, model, pid, edition, frames, findings):
    name = f"DeviceManifest_{pid}_{edition}.json"
    label = f"{model:04X}/{pid:04X}.{edition}"
    doc = load(root, f"products/{model}/mw/lighting-manifests/{name}")
    if doc is None:
        doc = load(root, f"lighting-engine/manifest/{name}")
    if doc is None:
        return None
    actual = number(doc["productId"], 1)
    vendor = number(doc["vendorId"], 1)
    if (vendor, actual) != (0x1532, pid):
        findings.add(f"{label} lighting file identifies {vendor:04X}:{actual:04X}")
        return {"identity": [vendor, actual]}
    config = doc.get("ledConfig", {})
    require(isinstance(config, dict), "invalid lighting layouts")
    record = {"features": digest({k: v for k, v in doc.items() if isinstance(v, bool)})}
    for key, layout in config.items():
        if not key.startswith("ledConfig_"):
            continue
        require(re.fullmatch(r"ledConfig_[0-9]{1,5}_[0-9]{1,5}", key), "invalid layout key")
        if layout == {}:
            findings.add(f"{label} empty layout records")
            record[key] = "empty"
            continue
        size = (number(layout["DeviceMaxRow"]), number(layout["DeviceMaxCol"]))
        index = number(layout["Layout"])
        if number(layout["PID"], 1) not in (model, pid) or number(layout["VID"], 1) != vendor:
            findings.add(f"{label} check embedded layout identity")
        if number(layout["EID"]) not in (0, edition) or index != int(key.split("_")[-1]):
            findings.add(f"{label} check edition or layout aliases")
        wire = frames.get((model, index))
        if wire and wire != size:
            findings.add(f"{label} {key} check frame dimensions against active LEDs")
        record[key] = digest(layout)
    return record


def scan(root, devices=DEVICES):
    root = root.resolve(strict=True)
    catalog, frames = inventory(devices)
    models, owners = dashboard(root)
    findings, guides, records = set(), defaultdict(set), {}
    for pid, parents in owners.items():
        model, variant = catalog.get(pid, (None, None))
        if (len(parents) == 1 and model not in parents) or (len(parents) > 1 and variant != "Shared"):
            names = ", ".join(f"{x:04X}" for x in sorted(parents))
            findings.add(f"{pid:04X} check catalog ownership for {names}")
    for model, ids in sorted(models.items()):
        label = f"{model:04X}"
        records[label] = {"connections": {pid: sorted(roles) for pid, roles in ids.items()}}
        doc = load(root, f"products/{model}/mw/manifest.json")
        editions = [0]
        if doc is None:
            findings.add(f"{label} no middleware file in capture")
        else:
            editions, details = middleware(doc, model, guides)
            records[label].update(details)
        for pid in sorted(ids):
            for ed in editions:
                layout = lighting(root, model, pid, ed, frames, findings)
                if layout is not None:
                    records[f"{label}/{pid:04X}.{ed}"] = layout
    for models_with_guide in guides.values():
        if len(models_with_guide) > 1:
            names = ", ".join(f"{x:04X}" for x in sorted(models_with_guide))
            findings.add(f"Shared firmware guide for {names}")
    return records, sorted(findings), (len(models), len(owners), len(records) - len(models))


def changes(before, after):
    for key in sorted(before.keys() | after.keys()):
        if key not in before:
            yield f"+ {key}"
        elif key not in after:
            yield f"- {key}"
        else:
            old, new = before[key], after[key]
            changed = [k for k in sorted(old.keys() | new.keys()) if old.get(k) != new.get(k)]
            if changed:
                yield f"~ {key} " + ", ".join(changed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    try:
        records, findings, counts = scan(args.capture)
        previous = scan(args.baseline)[0] if args.baseline else None
    except (ValueError, OSError, RecursionError, KeyError, TypeError, AttributeError) as e:
        parser.error(f"cannot read capture ({e})")
    print("{} models, {} connection IDs, {} lighting records".format(*counts))
    for finding in findings:
        print(f"? {finding}")
    if previous is not None:
        for change in changes(previous, records):
            print(change)


if __name__ == "__main__":
    main()
