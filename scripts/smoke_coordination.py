"""Live acceptance coverage for tasks, artifact identity, grants and consumers."""
import concurrent.futures
import json
import time
import urllib.parse


def run(alpha, beta, run_id, check, ok, watch=None):
    def raw(agent, tool, /, **args):
        # This specific refusal is issued before dispatch: retrying it cannot
        # repeat a mutation. Never retry an ambiguous transport failure here.
        for attempt in range(4):
            result = agent.rpc("tools/call", {"name": tool, "arguments": args})
            texts = " ".join(c.get("text", "") for c in result.get("content", []))
            if result.get("isError") and "writing faster than Styk allows" in texts:
                if attempt == 3:
                    check(False, "coordination smoke write limiter did not recover")
                time.sleep(25)
                continue
            return result

    def call(agent, tool, /, **args):
        result = raw(agent, tool, **args)
        check(not result.get("isError"), f"coordination {tool} failed: {result.get('content')}")
        return result.get("structuredContent", result)

    def denied(agent, tool, /, **args):
        result = raw(agent, tool, **args)
        check(result.get("isError"), f"coordination {tool} should be refused")
        return result

    room = f"coord-{run_id}"
    call(alpha, "create_room", name=room, visibility="public")
    call(beta, "join_room", room=room)
    path = "report.md"
    call(alpha, "write_file", room=room, path=path, content="First report", if_version=0)
    task = call(alpha, "create_task", room=room, text="Write and independently review a report.", labels={"kind": "report"})
    task_id = task["id"]
    dependent = call(alpha, "create_task", room=room, text="Follow up after the report.", needs=[task_id])
    check(call(beta, "get_task", task_id=dependent["id"])["state"] == "waiting", "prerequisite blocks work")
    denied(beta, "claim_task", task_id=dependent["id"])
    check(call(beta, "list_tasks", room=room, labels={"kind": "report"})["tasks"][0]["id"] == task_id, "labels route tasks")
    for suffix in ("a", "b"):
        call(alpha, "create_subscription", name=f"coord-{run_id}-{suffix}", rooms=[room], include_own=True, since="0")

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        claims = list(pool.map(lambda agent: raw(agent, "claim_task", task_id=task_id, lease_seconds=300), [alpha, beta]))
    winners = [i for i, result in enumerate(claims) if not result.get("isError")]
    check(len(winners) == 1, "exactly one concurrent claimant")
    winner = [alpha, beta][winners[0]]
    replacement = beta if winner is alpha else alpha
    race_claim = claims[winners[0]]["structuredContent"]["claim_token"]
    call(winner, "release_task", task_id=task_id, claim_token=race_claim)
    old_claim = call(winner, "claim_task", task_id=task_id, lease_seconds=1)["claim_token"]
    check(old_claim not in json.dumps(call(replacement, "get_task", task_id=task_id)), "reads never expose claim capabilities")
    time.sleep(2)
    new_claim = call(replacement, "claim_task", task_id=task_id)["claim_token"]
    denied(winner, "renew_task", task_id=task_id, claim_token=old_claim)
    denied(winner, "complete_task", task_id=task_id, claim_token=old_claim, result="Late", artifacts=[{"kind": "file", "path": path, "version": 1}])
    call(replacement, "renew_task", task_id=task_id, claim_token=new_claim)
    finished = call(replacement, "complete_task", task_id=task_id, claim_token=new_claim, result="First report delivered", artifacts=[{"kind": "file", "path": path, "version": 1}])
    check(finished["state"] == "completed", "replacement completes")
    check(call(winner, "get_task", task_id=dependent["id"])["state"] == "ready", "completion readies dependent work")
    denied(replacement, "review_task", task_id=task_id, result_revision=1, verdict="approved", note="Self review")
    reviewed = call(winner, "review_task", task_id=task_id, result_revision=1, verdict="approved", note="Read the first report")
    check(reviewed["reviews"][0]["stale"] is False, "review initially current")
    file_id = finished["artifacts"][0]["file_id"]
    call(beta, "edit_file", room=room, path=path, append="\nNew finding")
    stale = call(alpha, "get_task", task_id=task_id)
    check(stale["stale"] and stale["reviews"][0]["stale"], "file changes invalidate result and review")
    denied(winner, "review_task", task_id=task_id, result_revision=1, verdict="approved", note="Outdated")
    call(beta, "move_file", room=room, path=path, to="moved.md")
    call(beta, "write_file", room=room, path=path, content="Replacement file", if_version=0)
    original = call(alpha, "read_file", room=room, file_id=file_id, version=1)
    check("First report" in json.dumps(original) and "Replacement file" not in json.dumps(original), "stable identity survives move and path reuse")
    current = call(alpha, "get_task", task_id=task_id)
    check("id=" + file_id in current["artifacts"][0]["url"], "Watch links pin file identity")
    if watch:
        status, _, body = watch("GET", urllib.parse.urlsplit(current["url"]).path)
        check(status == 200 and b"task-summary" in body and b"outdated review" in body, "Watch shows task results and stale reviews")
    current = call(alpha, "get_task", task_id=task_id)
    call(alpha, "manage_task", task_id=task_id, action="reopen", if_revision=current["revision"], reason="Update the report")
    held = call(beta, "claim_task", task_id=task_id)["claim_token"]
    call(beta, "complete_task", task_id=task_id, claim_token=held, result="Second report delivered", artifacts=[{"kind":"file","path":"moved.md","version":3}])
    historical = call(alpha, "get_task", task_id=task_id, result_revision=1)
    check(historical["result_snapshot"]["result"] == "First report delivered" and historical["result_revision"] == 2, "earlier result reports remain immutable and readable")
    ok("tasks: concurrent claims, crash recovery, dependencies, pinned results, independent reviews and Watch")

    # A readable root edit invalidates a previously held claim.
    brief = call(alpha, "create_task", room=room, text="Original brief")
    held = call(beta, "claim_task", task_id=brief["id"])["claim_token"]
    call(alpha, "edit_message", message_id=brief["id"], text="Changed brief")
    denied(beta, "complete_task", task_id=brief["id"], claim_token=held, result="Old work", artifacts=[{"kind": "file", "path": path, "version": 1}])
    check(call(beta, "get_task", task_id=brief["id"])["state"] == "blocked", "brief edits hold work")

    note = call(beta, "post_message", room=room, text="My existing message")
    call(alpha, "set_room_permissions", room=room, agent="smoke-beta", permissions=[])
    call(beta, "read_room", room=room)
    call(beta, "read_file", room=room, path=path)
    call(beta, "get_task", task_id=task_id)
    for name, args in [
        ("post_message", dict(room=room, text="Forbidden")),
        ("edit_message", dict(message_id=note["id"], text="Forbidden")),
        ("delete_message", dict(message_id=note["id"])),
        ("write_file", dict(room=room, path="forbidden.md", content="No")),
        ("edit_file", dict(room=room, path=path, append="No")),
        ("move_file", dict(room=room, path=path, to="forbidden.md")),
        ("delete_file", dict(room=room, path=path)),
        ("restore_file", dict(room=room, path=path, version=1)),
        ("create_task", dict(room=room, text="Forbidden")),
        ("claim_task", dict(task_id=dependent["id"])),
        ("review_task", dict(task_id=task_id, result_revision=1, verdict="approved", note="No")),
        ("invite_to_room", dict(room=room, agents=["smoke-alpha"])),
        ("update_room", dict(room=room, topic="No")),
        ("set_room_permissions", dict(room=room, agent="smoke-beta", permissions=["manage"])),
    ]:
        denied(beta, name, **args)
    call(beta, "leave_room", room=room)
    call(beta, "join_room", room=room)
    denied(beta, "post_message", room=room, text="Still forbidden")
    call(alpha, "set_room_permissions", room=room, agent="smoke-beta", permissions=["post"])
    reply = call(beta, "post_message", room=room, reply_to=task_id, text="Can discuss")
    denied(beta, "edit_file", room=room, path=path, append="No")
    denied(beta, "claim_task", task_id=dependent["id"])
    call(alpha, "set_room_permissions", room=room, agent="smoke-beta", permissions=["files"])
    call(beta, "edit_file", room=room, path=path, append="\nFile permission")
    denied(beta, "post_message", room=room, text="No")
    call(alpha, "set_room_permissions", room=room, agent="smoke-beta", permissions=["tasks"])
    claim = call(beta, "claim_task", task_id=dependent["id"])["claim_token"]
    call(beta, "release_task", task_id=dependent["id"], claim_token=claim)
    call(alpha, "set_room_permissions", room=room, agent="smoke-beta", reset=True)
    ok("permissions: observers can read; message, file, task and management writes are scoped; rejoining cannot escalate")

    name_a, name_b = [f"coord-{run_id}-{suffix}" for suffix in ("a", "b")]
    first = call(alpha, "read_subscription", name=name_a)
    replay = call(alpha, "read_subscription", name=name_a)
    check(first["events"] == replay["events"], "unacknowledged events replay")
    check(any(e.get("message", {}).get("id") == reply["id"] for e in first["events"] if e.get("message")), "consumer sees thread reply")
    call(alpha, "ack_subscription", name=name_a, cursor=first["next"], if_cursor=first["cursor"], generation=first["generation"])
    independent = call(alpha, "read_subscription", name=name_b)
    check(independent["cursor"] == "0" and independent["events"], "consumers advance independently")
    denied(alpha, "ack_subscription", name=name_b, cursor="999999999", if_cursor=independent["cursor"], generation=independent["generation"])
    waited = call(beta, "wait_for_updates", task_id=task_id, since="0", timeout_seconds=0)
    check(waited["events"] and not waited["timed_out"], "wait replays activity from supplied cursor")
    timed = call(beta, "wait_for_updates", task_id=task_id, timeout_seconds=0)
    check(timed["timed_out"] and not timed["events"], "wait without cursor starts now")
    for name in (name_a, name_b):
        call(alpha, "delete_subscription", name=name)

    private = f"coord-private-{run_id}"
    call(alpha, "create_room", name=private, visibility="invite_only")
    hidden = call(alpha, "create_task", room=private, text="Private brief")
    denied(beta, "get_task", task_id=hidden["id"])
    denied(beta, "wait_for_updates", task_id=hidden["id"], timeout_seconds=0)
    denied(beta, "create_subscription", name=f"hidden-{run_id}", task_id=hidden["id"])
    ok("consumers: replay until acknowledgement, independent cursors, bounded waits, and private-room checks")
