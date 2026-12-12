"""Read-only Windows Codex request transport, image-history and byte diagnostics.

Original databases/rollouts are authoritative. A reserialized history is an
estimate of input for a full replay, never a measurement of a network request.
"""
from __future__ import annotations

import sys

sys.dont_write_bytecode = True

import argparse
import base64
import json
import os
import re
import sqlite3
from collections import Counter
from contextlib import closing
from datetime import datetime, timezone
from pathlib import Path

from read_codex_session_audit import source_stamp


MIB = 1024 * 1024
REFERENCE_BYTES = 16 * MIB
IMAGE_TYPES = {"input_image", "image", "image_url", "computer_screenshot"}
LOG_PREFIXES = ("codex_api::", "codex_http_client::", "codex_core::responses", "codex_core::client")
FEEDBACK_TAGS_TARGET = "feedback_tags"
FALLBACK_LOG_PREFIXES = ("codex_core::client", "codex_core::session::")
TRANSPORT_PROTOCOLS = {
    "responses_websocket": "WebSocket",
    "websocket": "WebSocket",
    "responses_http": "HTTP(S)",
    "http": "HTTP",
    "https": "HTTPS",
}
TRANSPORT_FIELD = re.compile(r"""(?<![\w.-])transport["']?\s*[:=]\s*["']?([a-z_]+)(?![\w.-])""", re.I)
WARMUP_FIELD = re.compile(r"""(?<![\w.-])(?:websocket\.)?warmup["']?\s*[:=]\s*["']?true\b""", re.I)
HTTP_ENDPOINT = re.compile(r"""(?<![\w.-])(?:http\.url|url|endpoint)["']?\s*[:=]\s*["']?(https?)://""", re.I)
HTTP_FALLBACK_NOTICE = re.compile(r"\bfalling back (?:from websockets? )?to https?\b", re.I)


def iso_time(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc).isoformat()


def connect_readonly(path):
    connection = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=5)
    connection.row_factory = sqlite3.Row
    connection.execute("PRAGMA query_only=ON")
    return connection


def state_database(root):
    candidates = [p for p in root.glob("state_*.sqlite") if re.fullmatch(r"state_\d+\.sqlite", p.name)]
    if not candidates:
        raise ValueError("no state_N.sqlite found in the selected Codex root")
    return max(candidates, key=lambda path: int(path.stem.split("_")[-1]))


def resolve_agent_path(root, agent_path):
    parent_thread = os.environ.get("CODEX_THREAD_ID")
    if not parent_thread:
        raise ValueError("--agent-path requires CODEX_THREAD_ID; use --thread-id for a known thread")
    with closing(connect_readonly(state_database(root))) as db:
        rows = db.execute("""
            SELECT t.id
            FROM thread_spawn_edges AS e JOIN threads AS t ON t.id = e.child_thread_id
            WHERE e.parent_thread_id = ? AND t.agent_path = ?
            LIMIT 2
        """, (parent_thread, agent_path)).fetchall()
    if len(rows) != 1:
        raise ValueError("--agent-path must identify one direct child; use --thread-id to disambiguate")
    return rows[0]["id"]


def discover(root, role, include_archived, thread_ids, limit):
    database = state_database(root)
    with connect_readonly(database) as connection:
        columns = {r[1] for r in connection.execute("PRAGMA table_info(threads)")}
        if not {"id", "agent_role", "rollout_path", "archived"} <= columns:
            raise ValueError("unsupported threads schema: role identity cannot be established")
        wanted = ["id", "agent_role", "rollout_path", "archived", "agent_nickname", "agent_path",
                  "model", "reasoning_effort", "updated_at", "created_at", "history_mode"]
        wanted = [name for name in wanted if name in columns]
        conditions, parameters = ["agent_role = ?"], [role]
        if not include_archived:
            conditions.append("archived = 0")
        if thread_ids:
            conditions.append("id IN (" + ",".join("?" for _ in thread_ids) + ")")
            parameters.extend(thread_ids)
        where = " AND ".join(conditions)
        total = connection.execute("SELECT count(*) FROM threads WHERE " + where, parameters).fetchone()[0]
        ordering = "updated_at DESC, id" if "updated_at" in columns else "id"
        rows = connection.execute("SELECT " + ",".join(wanted) + " FROM threads WHERE " + where
                                  + " ORDER BY " + ordering + " LIMIT ?", [*parameters, limit]).fetchall()
    return database, total, [dict(row) for row in rows]


def image_metrics(item):
    """Count actual structured image inputs, including images in tool outputs."""
    result = Counter()
    pending = [item]
    while pending:
        value = pending.pop()
        if isinstance(value, list):
            pending.extend(value)
            continue
        if not isinstance(value, dict):
            continue
        if value.get("type") in IMAGE_TYPES:
            result["image_occurrences"] += 1
            url = value.get("image_url", value.get("url"))
            if isinstance(url, dict):
                url = url.get("url")
            data = value.get("data")
            if isinstance(url, str) and url.startswith("data:image/") and ";base64," in url:
                result["inline_images"] += 1
                result["data_url_utf8_bytes"] += len(url.encode("utf-8"))
                data = url.split(",", 1)[1]
            elif isinstance(data, str) and value.get("type") == "image":
                result["inline_images"] += 1
            else:
                result["referenced_images_unknown_bytes"] += 1
                data = None
            if isinstance(data, str):
                result["base64_utf8_bytes"] += len(data.encode("utf-8"))
                try:
                    result["decoded_image_bytes"] += len(base64.b64decode(data, validate=True))
                except (ValueError, UnicodeError):
                    result["invalid_base64_images"] += 1
        for key, child in value.items():
            # An image_url wrapper already belongs to the image item above.
            if key != "image_url" and isinstance(child, (dict, list)):
                pending.append(child)
    return result


def summarize_item(item, line, turn, inherited=False):
    return {
        "line": line, "turn": turn, "type": item.get("type"), "role": item.get("role"),
        "inherited": inherited,
        "utf8_bytes": len(json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode("utf-8")),
        "ascii_json_bytes": len(json.dumps(item, ensure_ascii=True, separators=(",", ":")).encode("utf-8")),
        "images": dict(image_metrics(item)),
    }


def aggregate(items):
    images, inherited_images = Counter(), Counter()
    for item in items:
        images.update(item["images"])
        if item.get("inherited"):
            inherited_images.update(item["images"])
    return {
        "items": len(items),
        "compact_history_utf8_bytes": 2 + sum(i["utf8_bytes"] for i in items) + max(0, len(items) - 1),
        "ascii_escaped_history_bytes": 2 + sum(i["ascii_json_bytes"] for i in items) + max(0, len(items) - 1),
        "images": dict(images),
        "inherited_images": dict(inherited_images),
    }


def scan_rollout(path, max_bytes, max_line_bytes):
    before = source_stamp(path)
    issues, types = Counter(), Counter()
    if before["bytes"] > max_bytes:
        return {"snapshot": before, "issues": {"scan_byte_limit_exceeded": 1}, "history": None}
    items, turn = [], None
    running_utf8 = running_images = 0
    lines = compactions = tasks = image_views = 0
    last_time = last_model = last_effort = last_task_state = None
    identity = {}
    own_start_ordinal = 0
    peak_bytes = peak_images = 0
    replacement_line = None
    with path.open("rb") as handle:
        remaining = before["bytes"]
        while remaining:
            raw = handle.readline(min(remaining, max_line_bytes + 1))
            if not raw:
                issues["short_read"] += 1
                break
            remaining -= len(raw)
            lines += 1
            if len(raw) > max_line_bytes:
                issues["oversized_lines"] += 1
                while remaining and not raw.endswith(b"\n"):
                    raw = handle.readline(min(remaining, max_line_bytes + 1))
                    remaining -= len(raw)
                    if not raw:
                        break
                continue
            if not raw.endswith(b"\n"):
                issues["incomplete_tail"] += 1
                continue
            try:
                event = json.loads(raw)
                payload = event.get("payload", {})
                if not isinstance(payload, dict):
                    issues["unsupported_payload"] += 1
                    continue
                kind = event.get("type")
                ordinal = event.get("ordinal", lines - 1)
                inherited = isinstance(ordinal, int) and ordinal < own_start_ordinal
                types[kind] += 1
                last_time = event.get("timestamp", last_time)
                if kind == "session_meta":
                    if not identity:
                        identity = {"thread_id": payload.get("id"), "role": payload.get("agent_role"),
                                    "history_mode": payload.get("history_mode")}
                        boundary = payload.get("subagent_history_start_ordinal", 0)
                        if isinstance(boundary, int) and not isinstance(boundary, bool) and boundary >= 0:
                            own_start_ordinal = boundary
                        else:
                            issues["invalid_inherited_history_boundary"] += 1
                    elif payload.get("id") != identity.get("thread_id") and not inherited:
                        issues["unexpected_session_metadata"] += 1
                elif kind == "turn_context" and not inherited:
                    turn = payload.get("turn_id", turn)
                    last_model = payload.get("model", last_model)
                    last_effort = payload.get("effort", payload.get("reasoning_effort", last_effort))
                elif kind == "response_item":
                    summary = summarize_item(payload, lines, turn, inherited)
                    items.append(summary)
                    running_utf8 += summary["utf8_bytes"]
                    running_images += summary["images"].get("data_url_utf8_bytes", 0)
                    # Keep only byte summaries in memory, never the image strings.
                elif kind == "compacted":
                    compactions += 1
                    replacement = payload.get("replacement_history")
                    if isinstance(replacement, list) and all(isinstance(i, dict) for i in replacement):
                        items = [summarize_item(i, lines, None, None) for i in replacement]
                        replacement_line = lines
                        running_utf8 = sum(i["utf8_bytes"] for i in items)
                        running_images = sum(i["images"].get("data_url_utf8_bytes", 0) for i in items)
                    else:
                        issues["compaction_without_replacement_history"] += 1
                elif kind == "event_msg" and not inherited:
                    subtype = payload.get("type")
                    if subtype == "task_started":
                        tasks += 1
                        last_task_state = "started"
                    elif subtype in {"task_complete", "task_aborted", "turn_aborted"}:
                        last_task_state = subtype
                    elif subtype in {"thread_rolled_back", "conversation_rollback", "rollback"}:
                        # Exact rollback semantics are version-dependent. Do not guess.
                        issues["rollback_history_not_reconstructed"] += 1
                    elif subtype == "item_completed":
                        completed = payload.get("item", {})
                        if isinstance(completed, dict):
                            if completed.get("type") == "ImageView":
                                image_views += 1
                            elif completed.get("type") == "ContextCompaction":
                                issues["compaction_notice_requires_replacement_record"] += 1
                elif kind not in {"session_meta", "world_state", "token_usage_record", "event_msg", "turn_context",
                                  "inter_agent_communication_metadata"}:
                    issues["unsupported_record_type:" + str(kind)] += 1
                # Track a retained-history peak, not an actual request measurement.
                if kind in {"response_item", "compacted"}:
                    peak_bytes = max(peak_bytes, 2 + running_utf8 + max(0, len(items) - 1))
                    peak_images = max(peak_images, running_images)
            except (ValueError, UnicodeError, RecursionError, TypeError, AttributeError):
                issues["invalid_or_unsupported_json_record"] += 1
    after = source_stamp(path)
    if before != after:
        issues["source_changed_during_read"] += 1
    history = aggregate(items)
    return {
        "snapshot": before, "lines": lines, "last_event_time": last_time,
        "identity": identity,
        "own_history_start_ordinal": own_start_ordinal,
        "last_model": last_model, "last_effort": last_effort,
        "record_types": dict(types), "issues": dict(issues), "complete_scan": not issues,
        "task_starts_observed": tasks, "last_task_event": last_task_state,
        "image_view_events_observed": image_views, "compactions": compactions,
        "last_replacement_history_line": replacement_line,
        "history": history, "peak_retained_history_utf8_bytes": peak_bytes,
        "peak_retained_image_data_url_bytes": peak_images,
        "runtime_active_history_verified": False,
        "history_basis": "Visible response_item records after the last explicit replacement_history, if any; no unsupported rollback is guessed. This is not a runtime context snapshot.",
        "measurement_scope": "Stored image strings are measured; serialized recorded-history sizes are full-replay input estimates, not wire-request bytes. Runtime filtering, dynamic instructions/tools/options, and incremental WebSocket continuation may differ.",
    }


def numeric_field(text, field):
    match = re.search(r'(?<![\w])"?' + re.escape(field) + r'"?\s*[:=]\s*(\d+)', text)
    return int(match.group(1)) if match else None


def transport_observation(source, label, excerpt):
    protocol = TRANSPORT_PROTOCOLS.get(label)
    if not protocol or WARMUP_FIELD.search(excerpt) or "falling back" in excerpt.lower():
        return None
    if label == "responses_http":
        endpoint = HTTP_ENDPOINT.search(excerpt)
        if endpoint:
            protocol = endpoint.group(1).upper()
    return {**source, "value": label, "protocol": protocol, "scope": "most recent logged model request attempt"}


def scan_logs(connection, thread_id, limit, *, transport_only=False):
    if connection is None:
        if transport_only:
            return {"available": False, "issue": "log_database_missing", "rows_examined": 0,
                    "latest_transport_observation": None, "http_fallback_observation": None,
                    "log_limit_reached": False}
        return {"available": False, "issue": "log_database_missing", "request_bytes_measured": None}
    # The indexed thread query is bounded. Extract only short diagnostic fragments,
    # even if a log record itself contains a full, large request or image data URL.
    markers = [] if transport_only else ["pre_compression_bytes", "post_compression_bytes", "1009", "1011", "413", "falling back"]
    fragments = ["substr(feedback_log_body,1,4096) AS prefix", "substr(feedback_log_body,-4096) AS suffix"]
    for i, marker in enumerate(markers):
        literal = "'" + marker + "'"
        fragments.append("CASE WHEN instr(lower(feedback_log_body)," + literal + ")>0 THEN "
                         "substr(feedback_log_body,max(1,instr(lower(feedback_log_body)," + literal
                         + ")-80),320) ELSE '' END AS m" + str(i))
    sql = "SELECT id,ts,ts_nanos,target," + ",".join(fragments) + " FROM logs WHERE thread_id=? ORDER BY ts DESC,ts_nanos DESC,id DESC LIMIT ?"
    rows = connection.execute(sql, (thread_id, limit + 1))
    measurements, errors, latest_transport = [], [], None
    http_fallback = None
    looking_for_fallback = False
    scanned = 0
    older_rows_not_scanned = False
    error_counts = Counter()
    for row in rows:
        if scanned == limit:
            older_rows_not_scanned = True
            break
        scanned += 1
        target = row["target"] or ""
        native = target.startswith(LOG_PREFIXES)
        fallback_source = target.startswith(FALLBACK_LOG_PREFIXES)
        if target != FEEDBACK_TAGS_TARGET and not native and not fallback_source:
            continue
        excerpt = (row["prefix"] or "") + "\n" + (row["suffix"] or "")
        transports = TRANSPORT_FIELD.findall(excerpt)
        label = transports[-1].lower() if transports else None
        source = {"row_id": row["id"], "time": iso_time(row["ts"]), "target": target}
        fallback_notice = fallback_source and HTTP_FALLBACK_NOTICE.search(excerpt) is not None
        if latest_transport is None or looking_for_fallback:
            attempt = transport_observation(source, label, excerpt) if native or target == FEEDBACK_TAGS_TARGET else None
            if latest_transport is None and attempt:
                latest_transport = attempt
                looking_for_fallback = attempt["protocol"] != "WebSocket"
            elif looking_for_fallback:
                # Search behind the latest HTTP request and stop at a newer WebSocket segment.
                if fallback_notice:
                    http_fallback = source
                    looking_for_fallback = False
                elif attempt and attempt["protocol"] == "WebSocket":
                    looking_for_fallback = False
        if transport_only and latest_transport and not looking_for_fallback:
            break
        if transport_only or not (native or fallback_notice):
            continue
        text = "\n".join([excerpt, *(row[f"m{i}"] or "" for i in range(len(markers)))])
        pre, post = numeric_field(text, "pre_compression_bytes"), numeric_field(text, "post_compression_bytes")
        if native and pre is not None:
            transport = label or ("responses_websocket" if "responses_websocket" in target else None)
            measurements.append({**source, "transport": transport, "pre_compression_bytes": pre,
                                 "post_compression_bytes": post, "basis": "measured_log_counter"})
        lower = text.lower()
        categories = []
        if re.search(r'(?:close|code|status)[^\n]{0,100}\b1009\b|\b1009\b[^\n]{0,80}(?:close|message.too)', lower):
            categories.append("websocket_close_1009")
        if "message too large" in lower or "message too big" in lower:
            categories.append("message_too_large")
        if "keepalive ping timeout" in lower:
            categories.append("keepalive_ping_timeout")
        if "tls handshake eof" in lower:
            categories.append("tls_handshake_eof")
        if fallback_notice or ("falling back" in lower and ("http" in lower or "https" in lower)):
            categories.append("http_fallback")
        if re.search(r'(?:status|code)[=:" ]+413\b', lower):
            categories.append("http_413")
        for category in set(categories):
            error_counts[category] += 1
        if categories and len(errors) < 12:
            errors.append({**source, "categories": sorted(set(categories))})
    coverage = {"available": True, "rows_examined": scanned, "latest_transport_observation": latest_transport,
                "http_fallback_observation": http_fallback}
    if transport_only:
        return {**coverage, "log_limit_reached": older_rows_not_scanned}
    latest = measurements[0] if measurements else None
    maximum = max(measurements, key=lambda m: m["pre_compression_bytes"]) if measurements else None
    return {
        **coverage, "older_rows_not_scanned": older_rows_not_scanned,
        "request_bytes_measured": {"latest": latest, "maximum": maximum} if measurements else None,
        "request_byte_log_observations": len(measurements), "recent_byte_observations": measurements[:12],
        "error_counts": dict(error_counts), "recent_errors": errors,
        "scope": "Counters describe individual logged attempts, possibly HTTP and from a different time than the rollout snapshot. Never sum them into one request. Log rows are not a count of unique model requests.",
    }


def build_transport_report(args):
    root = args.codex_root.resolve()
    thread_id = resolve_agent_path(root, args.agent_path) if args.agent_path else args.thread_id[0]
    path = root / "logs_2.sqlite"
    log_exists = path.is_file()
    if log_exists:
        with closing(connect_readonly(path)) as logs:
            evidence = scan_logs(logs, thread_id, args.log_limit, transport_only=True)
    else:
        evidence = scan_logs(None, thread_id, args.log_limit, transport_only=True)
    return {"schema": "codex.transport-diagnostics/v1", "thread_id": thread_id,
            "log_database": str(path) if log_exists else None, **evidence}


def render_transport(report):
    observed = report["latest_transport_observation"]
    if observed:
        fallback = " | fallback" if report["http_fallback_observation"] else ""
        return f"{observed['protocol']} | {observed['time']} | {observed['target']}{fallback}"
    reason = report.get("issue") or ("log_limit_reached" if report["log_limit_reached"] else "no_logged_transport")
    return f"unknown | {reason}"


def build_report(args):
    root = args.codex_root.resolve()
    state_db, total, agents = discover(root, args.role, args.include_archived, args.thread_id, args.max_agents)
    logs_path = root / "logs_2.sqlite"
    logs = connect_readonly(logs_path) if logs_path.is_file() else None
    report = {
        "schema": "codex.payload-diagnostics/v1", "generated_at": datetime.now(timezone.utc).isoformat(),
        "codex_root": str(root), "state_database": str(state_db), "log_database": str(logs_path) if logs else None,
        "role": args.role, "include_archived": args.include_archived, "matching_agents": total,
        "agents_not_scanned": max(0, total - len(agents)), "reference_boundary_bytes": REFERENCE_BYTES,
        "boundary_status": "reference_only_not_a_verified_limit_for_this_host",
        "agents": [],
    }
    try:
        for number, agent in enumerate(agents, 1):
            row = {"alias": "V" + str(number).zfill(2), **agent}
            raw_path = Path(agent["rollout_path"])
            path = raw_path.resolve() if raw_path.is_absolute() else (root / raw_path).resolve()
            try:
                if not path.is_relative_to(root):
                    raise ValueError("rollout outside the selected Codex root; not read")
                row["context"] = scan_rollout(path, args.max_scan_bytes, args.max_line_bytes)
                identity = row["context"].get("identity", {})
                if row["context"].get("history") is not None and identity.get("thread_id") != agent["id"]:
                    row["context"]["issues"]["session_identity_missing_or_mismatched"] = 1
                    row["context"]["complete_scan"] = False
                    row["context"]["history"] = None
            except (OSError, ValueError) as error:
                row["context"] = {"history": None, "issues": {"source_unavailable": str(error)}}
            try:
                row["logs"] = scan_logs(logs, agent["id"], args.log_limit)
            except sqlite3.Error as error:
                row["logs"] = {"available": False, "issue": str(error), "request_bytes_measured": None}
            report["agents"].append(row)
    finally:
        if logs:
            logs.close()
    report["assessment"] = {
        "measured_request_threads": sum(bool(a["logs"].get("request_bytes_measured")) for a in report["agents"]),
        "threads_with_observed_close_1009": sum(bool(a["logs"].get("error_counts", {}).get("websocket_close_1009")) for a in report["agents"]),
        "conclusion": "Existing observations alone do not establish a 16 MiB WebSocket acceptance/rejection boundary. Full request measurements must be paired with the outcome of the same attempt and route; HTTP measurements and retained-history estimates cannot establish that boundary.",
    }
    return report


def mib(value):
    return "?" if value is None else f"{value / MIB:.3f}"


def render_model(report):
    lines = [f"Role {report['role']}: {len(report['agents'])}/{report['matching_agents']} threads; reference 16 MiB (not locally verified).",
             "Stored image bytes = observed; recorded-history JSON = full-replay estimate; logged request bytes = measured counters.",
             "agent | nickname | task starts | stored image inputs | image data URLs MiB (observed) | recorded JSON MiB (estimate) | request MiB latest/max (measured) | Close1009 | coverage"]
    for agent in report["agents"]:
        context = agent["context"]
        history = context.get("history") or {}
        images = history.get("images", {})
        measured = agent["logs"].get("request_bytes_measured") or {}
        latest, maximum = measured.get("latest") or {}, measured.get("maximum") or {}
        issues = context.get("issues", {})
        coverage = "partial:" + ",".join(issues) if issues else "scanned"
        if agent["logs"].get("older_rows_not_scanned"):
            coverage += ";older_logs_omitted"
        if not agent["logs"].get("available"):
            coverage += ";logs_unavailable"
        elif agent["logs"].get("rows_examined") == 0:
            coverage += ";no_retained_logs"
        name = str(agent.get("agent_nickname") or agent.get("agent_path") or "-").replace("\n", " ")[:60]
        count = str(images.get("image_occurrences", 0)) if history else "?"
        if history.get("inherited_images", {}).get("image_occurrences"):
            count += " (inherited:" + str(history["inherited_images"]["image_occurrences"]) + ")"
        known_size = mib(images.get("data_url_utf8_bytes", 0) if history else None)
        if images.get("referenced_images_unknown_bytes") or images.get("invalid_base64_images"):
            known_size += "+unknown"
        lines.append(" | ".join([agent["alias"], name, str(context.get("task_starts_observed", "?")), count,
                                  known_size,
                                  mib(history.get("compact_history_utf8_bytes")),
                                  mib(latest.get("pre_compression_bytes")) + "/" + mib(maximum.get("pre_compression_bytes")),
                                  str(agent["logs"].get("error_counts", {}).get("websocket_close_1009", 0)), coverage]))
    lines.extend(["Unknown request bytes are not zero. Recorded-history image totals do not prove all those images remain in the current model context.",
                  "A WebSocket transport record describes a logged event/attempt; it is not a live status field.",
                  "16 MiB boundary: not established by this offline audit; no model/network probe was sent."])
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codex-root", type=Path, default=Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")))
    parser.add_argument("--role", default="view-evidence")
    parser.add_argument("--include-archived", action="store_true")
    parser.add_argument("--thread-id", action="append", default=[])
    parser.add_argument("--agent-path", help="Exact task path of a direct child of CODEX_THREAD_ID in --transport-only.")
    parser.add_argument("--transport-only", action="store_true",
                        help="Read the latest logged request transport for one --thread-id or --agent-path.")
    parser.add_argument("--max-agents", type=int, default=256)
    parser.add_argument("--max-scan-bytes", type=int, default=512 * MIB)
    parser.add_argument("--max-line-bytes", type=int, default=64 * MIB)
    parser.add_argument("--log-limit", type=int, default=10_000)
    parser.add_argument("--view", choices=("model", "machine"), default="model")
    parser.add_argument("--output", type=Path, help="Optional new machine report outside the Codex root; never overwrites an existing file.")
    args = parser.parse_args(argv)
    if os.name != "nt":
        parser.error("this tool supports Windows Codex hosts only")
    if args.transport_only and len(args.thread_id) + bool(args.agent_path) != 1:
        parser.error("--transport-only requires one --thread-id or one --agent-path")
    if args.agent_path and not args.transport_only:
        parser.error("--agent-path requires --transport-only")
    if not 1 <= args.max_agents <= 10_000 or not 1 <= args.log_limit <= 100_000:
        parser.error("agent/log limits must be positive and within the documented bounds")
    if not 1 <= args.max_line_bytes <= args.max_scan_bytes <= 2 * 1024 * MIB:
        parser.error("read limits must satisfy 1 <= line <= scan <= 2 GiB")
    if args.output and args.output.resolve().is_relative_to(args.codex_root.resolve()):
        parser.error("report output must be outside the read-only Codex root")
    try:
        report = build_transport_report(args) if args.transport_only else build_report(args)
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            with args.output.open("x", encoding="utf-8", newline="\n") as handle:
                json.dump(report, handle, ensure_ascii=False, indent=2)
                handle.write("\n")
        if args.view == "machine":
            print(json.dumps(report, ensure_ascii=False, indent=2))
        else:
            print(render_transport(report) if args.transport_only else render_model(report))
    except (OSError, ValueError, sqlite3.Error) as error:
        print("payload diagnostics: " + str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
