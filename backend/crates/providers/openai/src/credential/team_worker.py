"""Team administration protocol, separate from login and inference.

Adapted from 5xTeam 371f3eb (workflow/client.go and team_members.go).
All results are structured allowlists; raw upstream errors never leave the worker.
"""


def team_text(value, limit=256):
    return "".join(c for c in value if c.isprintable()).strip()[:limit] if isinstance(value, str) else ""


def team_id(value):
    if (not isinstance(value, str) or not value or len(value) > 128
            or any(not (c.isascii() and (c.isalnum() or c in "_-")) for c in value)):
        raise LoginError("team_invalid_identifier")
    return value


def team_rows(value, keys):
    if not isinstance(value, dict):
        raise LoginError("team_response_invalid")
    for key in keys:
        if isinstance(value.get(key), list):
            rows = value[key]
            if any(not isinstance(row, dict) for row in rows):
                raise LoginError("team_response_invalid")
            return rows
    raise LoginError("team_response_invalid")


def seat_kind(value):
    key = team_text(value, 64).lower()
    return {"premium": "prolite", "5x": "prolite", "standard": "default"}.get(key, key)


def team_timestamp(value):
    if not isinstance(value, str):
        return None
    try:
        parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
        return parsed.astimezone(timezone.utc).isoformat() if parsed.tzinfo else None
    except (ValueError, OverflowError):
        return None


def team_expiry(accounts, workspace):
    # Only accept entitlement dates for the exact selected workspace.
    dates = set()
    for key, item in accounts.items() if isinstance(accounts, dict) else enumerate(accounts):
        if not isinstance(item, dict):
            continue
        account = item.get("account", item)
        entitlement = item.get("entitlement")
        if not isinstance(account, dict) or not isinstance(entitlement, dict):
            continue
        if (account.get("account_id") or account.get("id") or key) == workspace:
            date = team_timestamp(entitlement.get("expires_at"))
            if date:
                dates.add(date)
    return dates.pop() if len(dates) == 1 else None


def team_member(row):
    return {"id": team_text(row.get("id"), 128),
            "email": team_text(row.get("email") or row.get("email_address"), 254).lower(),
            "name": team_text(row.get("name")), "role": team_text(row.get("role"), 64),
            "seatType": seat_kind(row.get("seat_type") or row.get("seatType")),
            "active": row.get("deactivated_time") in (None, ""),
            "joinedAt": team_timestamp(row.get("created_time")),
            "deactivatedAt": team_timestamp(row.get("deactivated_time")),
            "reclaimableSeatType": seat_kind(row.get("reclaimable_seat_type")) or None}


def team_invitation(row):
    return {"id": team_text(row.get("id"), 128),
            "email": team_text(row.get("email_address") or row.get("email"), 254).lower(),
            "status": team_text(row.get("status") or row.get("invite_type"), 64),
            "seatType": seat_kind(row.get("seat_type") or row.get("seatType"))}


def seat_count(row, *keys):
    for key in keys:
        n = row.get(key) if isinstance(row, dict) else None
        if type(n) is int and 0 <= n <= 1000000:
            return n
    return None


def team_seats(value):
    entries = value.get("seat_capacity", []) if isinstance(value, dict) else None
    if not isinstance(entries, list):
        raise LoginError("team_capacity_unknown")
    assigned = value.get("assigned") or {}
    if not isinstance(assigned, dict):
        assigned = {}
    assigned = {seat_kind(key): n for key, n in assigned.items()}
    result = []
    for row in entries:
        if not isinstance(row, dict):
            raise LoginError("team_capacity_unknown")
        kind = seat_kind(row.get("type"))
        if kind:
            result.append({"seatType": kind, "paid": seat_count(row, "paid"), "held": seat_count(row, "held"),
                           "available": seat_count(row, "available"), "used": seat_count(assigned, kind)})
    for kind in ("default", "prolite"):
        used = seat_count(assigned, kind)
        if used is not None and not any(s["seatType"] == kind for s in result):
            result.append({"seatType": kind, "used": used, "paid": None, "held": None, "available": None})
    return result


def legacy_seats(pages, members, pending, counts, subscription):
    """Only infer availability when a complete breakdown and a capacity are known."""
    limits = {}
    for page in pages:
        for container in [page] + [page.get(k) for k in ("seat_limits", "seat_capacity", "capacity", "seats")]:
            if not isinstance(container, dict):
                continue
            for key, values in container.items():
                kind = seat_kind(key.removesuffix("_seats"))
                if kind not in ("default", "prolite") or not isinstance(values, dict):
                    continue
                info = (seat_count(values, "paid", "total", "total_seats", "max_seats", "seat_count"),
                        seat_count(values, "available", "remaining", "remaining_seats", "available_seats"),
                        seat_count(values, "held"))
                old = limits.get(kind, (None, None, None))
                limits[kind] = tuple(n if n is not None else prev for n, prev in zip(info, old))
    used = {}
    complete = members is not None
    for row in members or []:
        if not row["active"] or row["role"].lower() in ("owner", "admin", "account-owner", "account-admin"):
            continue
        kind = row["seatType"]
        if not row["role"] or kind not in ("default", "prolite"):
            complete = False
        else:
            used[kind] = used.get(kind, 0) + 1
    if not complete:
        # A summary is an alternative to the member breakdown, never an
        # extra bucket to which we can safely add pending invitations.
        used = {k: n for k in ("default", "prolite") if (n := seat_count(counts, k)) is not None}
    elif pending is None or any(i["seatType"] not in ("default", "prolite") for i in pending):
        complete = False
    else:
        for invitation in pending:
            kind = invitation["seatType"]
            used[kind] = used.get(kind, 0) + 1
    by_type = {s["seatType"]: s for s in subscription}
    for kind in ("default", "prolite"):
        if kind not in used and kind not in limits:
            continue
        paid, available, held = limits.get(kind, (None, None, None))
        assigned = used.get(kind, 0 if complete else None)
        partial = by_type.get(kind, {})
        if partial.get("used") is not None:
            assigned = partial["used"]
        if partial.get("held") is not None:
            held = partial["held"]
        if complete and available is None and paid is not None and paid >= assigned + (held or 0):
            available = paid - assigned - (held or 0)
        by_type[kind] = {"seatType": kind, "paid": paid, "used": assigned, "available": available, "held": held}
    return list(by_type.values())


def run_team(login):
    command = login.request.get("team")
    if not isinstance(command, dict):
        raise LoginError("team_response_invalid")
    workspace = team_id(command.get("workspaceId"))
    operation = command.get("operation")
    if operation == "prepare_login":
        login.establish_web(allow_login=True)
        return {"ok": True, "web_session": login.web_snapshot()}
    recovery_remove = operation in ("recovery_remove", "recovery_leave")
    if recovery_remove:
        operation = "remove" if operation == "recovery_remove" else "leave"
    email = team_text(command.get("email"), 254).lower()
    seat = command.get("seatType")
    recovery_scan = operation == "recovery_snapshot"
    scan_seats = operation == "scan_seats" or recovery_scan
    if scan_seats:
        operation = "snapshot"
    if operation not in ("snapshot", "inspect", "invite", "request_join", "approve", "accept", "remove", "leave", "switch_seat", "merge_personal", "verify_merge_personal"):
        raise LoginError("unsupported_action")
    if operation in ("invite", "approve") and seat not in ("default", "prolite"):
        raise LoginError("team_invalid_seat")
    login.establish_web(allow_login=True)
    login.stage = "team_" + operation
    prefix = "/accounts/" + workspace

    def fetch(method, path, payload=None):
        route = path.split("?", 1)[0]
        headers = {"Authorization": "Bearer " + login.web_token,
                   "chatgpt-account-id": workspace, "oai-device-id": login.did,
                   "oai-session-id": login.sid, "oai-language": "zh-CN",
                   "Referer": WEB + "/admin/members", "Origin": WEB,
                   "x-openai-target-path": "/backend-api" + route,
                   "x-openai-target-route": "/backend-api" + route.replace(workspace, "{account_id}")}
        if operation == "leave" and method == "DELETE":
            headers["Accept"] = "*/*"
            headers["x-openai-target-route"] = "/backend-api/accounts/{account_id}/users/{user_id}"
        return login.fetch(method, WEB + "/backend-api" + path, headers=headers,
                           **({"json": payload} if payload is not None else {}))

    pages = []

    def rows(path, keys, query=""):
        result, seen = [], set()
        offset = 0
        for _ in range(400):
            params = {"offset": offset, "limit": 25, "query": query}
            response = login.body(fetch("GET", path + ("&" if "?" in path else "?") + urlencode(params)))
            page = team_rows(response, keys)
            if operation == "snapshot" and offset == 0 and "include_pending=false" not in path:
                pages.append(response)
            for row in page:
                key = row.get("id")
                if not isinstance(key, str) or not key or key in seen:
                    raise LoginError("team_response_invalid")
                seen.add(key)
            result.extend(page)
            total = response.get("total")
            if total is not None and (type(total) is not int or total < offset + len(page)):
                raise LoginError("team_response_invalid")
            if not page and type(total) is int and total > offset:
                raise LoginError("team_response_invalid")
            if not page or (type(total) is int and total >= 0 and offset + len(page) >= total):
                return result
            if len(page) < 25 and not (type(total) is int and total > offset + len(page)):
                return result
            offset += len(page)
        raise LoginError("team_pagination_limit")

    def member():
        if not email:
            raise LoginError("team_identity_mismatch")
        found = [team_member(row) for row in rows(prefix + "/users", ("items", "users", "members"), email)
                 if team_text(row.get("email") or row.get("email_address"), 254).lower() == email]
        if len(found) > 1:
            raise LoginError("team_identity_mismatch")
        return found[0] if found else None

    def invites(requests=False, query=None):
        path = prefix + "/invites?include_pending=" + ("false" if requests else "true") + "&include_requests=true"
        return [team_invitation(row) for row in rows(path, ("items", "invites", "account_invites"), email if query is None else query)]

    def mutate(method, path, payload=None):
        login.effect_started = True
        acknowledged(fetch(method, path, payload))

    result = {"ok": True, "member": None, "invited": False, "requested": False}
    if operation in ("snapshot", "inspect", "invite", "approve", "remove", "switch_seat"):
        accounts = login.memberships()
        directory = workspace_directory(accounts)
        current = next((w for w in directory if w["id"] == workspace and w["available"]), None)
        if current is None or current["plan"] not in ("business", "enterprise", "edu"):
            raise LoginError("team_workspace_unavailable")
    if operation == "snapshot":
        members, invitations = None, None
        try:
            members = [team_member(row) for row in rows(prefix + "/users", ("items", "users", "members"))]
        except LoginError as error:
            if str(error) != "upstream_rejected":
                raise
        try:
            invitations = invites(query="")
        except LoginError as error:
            if str(error) != "upstream_rejected":
                raise
        seats, seats_error = [], None
        try:
            seats = team_seats(login.body(fetch("GET", "/subscriptions?" + urlencode({"account_id": workspace}))))
        except LoginError as error:
            if str(error) not in ("upstream_rejected", "team_capacity_unknown", "team_transport"):
                raise
        if recovery_scan:
            for kind in ("default", "prolite"):
                counts = [s for s in seats if s["seatType"] == kind]
                if len(counts) != 1 or any(counts[0][key] is None for key in ("paid", "held", "available")):
                    raise LoginError("team_capacity_unknown")
        if not recovery_scan and not any(s["paid"] is not None or s["available"] is not None for s in seats):
            pending = invitations
            if invitations and members is not None:
                try:
                    requests = {r["id"] for r in invites(requests=True, query="")}
                    pending = [i for i in invitations if i["id"] not in requests]
                except LoginError as error:
                    if str(error) != "upstream_rejected":
                        raise
                    pending = None
            counts = {}
            if members is None or any(not m["role"] or m["seatType"] not in ("default", "prolite") for m in members):
                try:
                    counts = login.body(fetch("GET", prefix + "/users/seat_type_counts")).get("seat_type_counts")
                except LoginError as error:
                    if str(error) != "upstream_rejected":
                        raise
            seats = legacy_seats(pages, members, pending, counts, seats)
            seats_error = "订阅信息不完整，显示备用席位统计" if seats else "席位信息暂不可用"
        if members is None and not seats:
            raise LoginError("team_response_invalid")
        holds = None
        if scan_seats:
            # A separate filtered directory must never contribute to active member counts.
            held_rows = rows(prefix + "/users?active_vacancy_hold_seat_type=prolite", ("items", "users", "members"))
            holds = [team_member(row) for row in held_rows]
            if any(not m["deactivatedAt"] or not m["email"] or m["reclaimableSeatType"] != "prolite" for m in holds):
                raise LoginError("team_response_invalid")
            # Read-only reviews need the Premium hold count, not a vacant standard seat.
            if seats_error is None:
                premium = [s for s in seats if s["seatType"] == "prolite"]
                if len(premium) != 1 or premium[0]["held"] is None:
                    seats_error = "订阅未返回唯一的 Premium 临停数量，请刷新后再核实"
        result["snapshot"] = {"workspaceId": workspace, "name": current["name"], "planType": current["plan"],
                              "expiresAt": team_expiry(accounts, workspace),
                              "heldMembers": holds,
                              "checkedAt": datetime.now(timezone.utc).isoformat(), "members": members or [],
                              "membersUnavailable": members is None, "invitationsUnavailable": invitations is None,
                              "invitations": invitations or [], "seats": seats, "seatsError": seats_error}
    elif operation in ("inspect", "invite", "approve", "remove", "switch_seat"):
        result["member"] = member()
        if operation == "inspect":
            if result["member"] is None or not result["member"]["active"]:
                result["requested"] = any(i["email"] == email for i in invites(requests=True))
                result["invited"] = any(i["email"] == email for i in invites()) if not result["requested"] else False
        elif operation == "invite" and (result["member"] is None or not result["member"]["active"]):
            result["requested"] = any(i["email"] == email for i in invites(requests=True))
            if not result["requested"] and not any(i["email"] == email for i in invites()):
                mutate("POST", prefix + "/invites", {"email_addresses": [email], "resend_emails": False,
                       "role": "standard-user", "seat_type": seat, "flow_id": str(uuid.uuid4()),
                       "submission_id": str(uuid.uuid4())})
            result["invited"] = True
        elif operation == "approve" and (result["member"] is None or not result["member"]["active"]):
            matches = [i for i in invites(requests=True) if i["email"] == email]
            if len(matches) != 1:
                raise LoginError("team_request_missing")
            mutate("PATCH", prefix + "/invites/" + team_id(matches[0]["id"]),
                   {"role": "standard-user", "seat_type": seat, "accept_request": True})
        elif operation == "switch_seat":
            target = result["member"]
            ids = command.get("mutation")
            if (not target or not target["active"] or target["id"] != command.get("memberId")
                    or email == login.request["email"].lower()
                    or target["role"] not in ("standard-user", "member", "user")
                    or target["seatType"] != "prolite" or seat != "default"):
                raise LoginError("team_protected_member")
            try:
                if not isinstance(ids, list) or len(ids) != 2:
                    raise ValueError()
                for value in ids:
                    uuid.UUID(value)
            except (ValueError, TypeError, AttributeError):
                raise LoginError("team_invalid_identifier") from None
            seats = team_seats(login.body(fetch("GET", "/subscriptions?" + urlencode({"account_id": workspace}))))
            for kind in ("default", "prolite"):
                counts = [s for s in seats if s["seatType"] == kind]
                if len(counts) != 1 or any(counts[0][key] is None for key in ("paid", "held", "available")):
                    raise LoginError("team_capacity_unknown")
            if next(s for s in seats if s["seatType"] == "default")["available"] < 1:
                raise LoginError("team_capacity_unknown")
            mutate("POST", prefix + "/users/" + team_id(target["id"]) + "/seat/update",
                   {"operation": "switch", "seat_type": "default", "flow_id": ids[0], "mutation_attempt_id": ids[1]})
        elif operation == "remove" and result["member"] is not None:
            target = result["member"]
            if (target["id"] != command.get("memberId") or email == login.request["email"].lower()
                    or target["role"] not in ("standard-user", "member", "user")
                    or (recovery_remove and (not target["active"] or target["seatType"] != "default"))):
                raise LoginError("team_protected_member")
            mutate("DELETE", prefix + "/users/" + team_id(target["id"]))
    elif operation == "request_join":
        mutate("POST", prefix + "/invites/request")
    elif operation == "accept":
        mutate("POST", prefix + "/invites/accept", {})
    elif operation == "leave":
        if email != login.request["email"].lower():
            raise LoginError("team_identity_mismatch")
        target = member()
        if target is not None:
            if (target["id"] != command.get("memberId") or target["role"] not in ("standard-user", "member", "user")
                    or (recovery_remove and (not target["active"] or target["seatType"] != "default"))):
                raise LoginError("team_protected_member")
            mutate("DELETE", prefix + "/users/" + team_id(target["id"]))
    elif operation in ("merge_personal", "verify_merge_personal"):
        directory = workspace_directory(login.memberships())
        source = command.get("sourceWorkspaceId")
        def team_accessible(items):
            return any(w["id"] == workspace and w["available"]
                       and w["plan"] in ("business", "enterprise", "edu") for w in items)
        if operation == "merge_personal":
            if not team_accessible(directory):
                raise LoginError("team_workspace_unavailable")
            # The transfer endpoint takes only the destination. Do not guess
            # which personal account it would use when the directory is ambiguous.
            personal = [w for w in directory if w["plan"] in ("free", "go", "plus", "pro")]
            if (not source or len(personal) != 1 or not personal[0]["available"]
                    or personal[0]["id"] != source or any(w["available"] and not w["plan"] for w in directory)):
                raise LoginError("team_source_mismatch")
            mutate("POST", "/accounts/transfer", {"workspace_id": workspace, "target_account_id": workspace, "transfer_personal": True})
            directory = workspace_directory(login.memberships())
        # Loss of access to either side is not proof of a transfer.
        if not source or not team_accessible(directory) or any(w["id"] == source for w in directory):
            raise LoginError("team_transfer_unconfirmed")
    result["web_session"] = login.web_snapshot()
    return result
