"""Read an explicitly configured INBOX without setting the remote Seen flag."""
import hashlib
import imaplib
import json
import re
import ssl
import sys
from datetime import datetime, timezone
from email import policy
from email.parser import BytesParser
from email.utils import parsedate_to_datetime
from html.parser import HTMLParser


class PlainText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.ignore = 0

    def handle_starttag(self, tag, attrs):
        if tag in ("script", "style", "head"):
            self.ignore += 1

    def handle_endtag(self, tag):
        if tag in ("script", "style", "head"):
            self.ignore = max(0, self.ignore - 1)

    def handle_data(self, data):
        if not self.ignore:
            self.parts.append(data.strip())


def text(value, limit):
    return "".join(c for c in str(value or "") if c.isprintable() or c == "\n").strip()[:limit]


def hide_links(value):
    return re.sub(r"https?://\S+", "[链接已隐藏]", value, flags=re.IGNORECASE)


def parse_message(raw, mailbox, validity, uid, metadata=b""):
    msg = BytesParser(policy=policy.default).parsebytes(raw)
    sender = hide_links(text(msg["From"], 300))
    subject = hide_links(text(msg["Subject"], 500))
    part = msg.get_body(preferencelist=("plain", "html"))
    body = part.get_content() if part else ""
    if part and part.get_content_subtype() == "html":
        parser = PlainText()
        parser.feed(body)
        body = "\n".join(p for p in parser.parts if p)
    content = " ".join((subject + "\n" + body).lower().split())
    if re.search(r"重置密码|密码重置|登录链接|password reset|magic link|reset your password", content):
        return None
    category = "other"
    verification = re.search(r"验证码|校验码|动态码|登录码|一次性密码|one.time (?:code|password)|"
                             r"verification code|sign.in code|log[ -]?in code|\botp\b|security code|passcode", content)
    if verification and not re.search(r"登录|\b(?:sign[ -]?in|log[ -]?in)\b", content):
        return None
    if verification:
        # Only record arrival. All mail-supplied text may contain login material.
        category, sender, subject = "security", "邮箱通知", "收到登录验证邮件"
        body = "请在原邮箱查看邮件，并在你发起登录的页面完成验证。"
    else:
        for key, terms in (("invitation", ("invitation", "invited", "邀请")),
                           ("team", ("workspace", "team", "团队", "工作区")),
                           ("billing", ("invoice", "billing", "subscription", "账单", "订阅")),
                           ("security", ("security", "安全", "suspicious"))):
            if any(t in subject.lower() for t in terms):
                category = key
                break
        numeric = r"(?<!\d)\d{6}(?!\d)"
        if re.search(numeric, content):
            if category != "billing" or re.search(r"登录|验证|安全码|login|sign.in|security|verif|code", content):
                return None
            subject, body = (re.sub(numeric, "[已隐藏]", value) for value in (subject, body))
        sender = re.sub(numeric, "[已隐藏]", sender)
    try:
        internal = re.search(rb'INTERNALDATE "([^"]+)"', metadata)
        date = (datetime.strptime(internal[1].decode("ascii"), "%d-%b-%Y %H:%M:%S %z")
                if internal else parsedate_to_datetime(str(msg["Date"])))
        if date.tzinfo is None or date.year < 1970:
            raise ValueError()
        date = date.astimezone(timezone.utc)
    except (TypeError, ValueError, OverflowError):
        date = datetime.now(timezone.utc)
    identity = f"{mailbox}\0{validity}\0{uid}"
    body = text(hide_links(body), 24001)
    if not verification and (len(raw) >= 262144 or len(body) > 24000):
        body = body[:24000] + "\n[正文可能已截断]"
    return {"id": hashlib.sha256(identity.encode()).hexdigest(), "sender": sender,
            "subject": subject, "category": category, "received_at": date.isoformat(),
            "body": body}


def checked(result):
    if result[0] != "OK":
        raise ValueError()
    return result[1]


def window(client, start, end):
    if start > end:
        return []
    rows = checked(client.fetch(f"{start}:{end}", "(UID)"))
    ids = {}
    for row in rows:
        match = re.match(rb"(\d+) \(.*?\bUID (\d+)\b", row, re.I) if isinstance(row, bytes) else None
        if match:
            ids[int(match[1])] = int(match[2])
    # A missing row invalidates the page, so a retry cannot skip unseen messages.
    return [ids[n] for n in range(start, end + 1)]


def after_uid(client, total, uid):
    # UIDs increase with message sequence numbers but need not be contiguous.
    lo, hi = 1, total + 1
    while lo < hi:
        mid = (lo + hi) // 2
        if window(client, mid, mid)[0] > uid:
            hi = mid
        else:
            lo = mid + 1
    return lo


def collect(client, request):
    total = int(checked(client.select("INBOX", readonly=True))[0])
    validity = int(client.response("UIDVALIDITY")[1][0])
    same = request.get("validity") == validity
    older = request["older"]
    if older and (not same or not request.get("oldest")):
        return {"state": "changed"}
    initial = not same or not request.get("newest")
    if older:
        end = after_uid(client, total, request["oldest"] - 1) - 1
        options = window(client, max(1, end - 25), end)
    elif initial:
        options = window(client, max(1, total - 25), total)
    else:
        options = [u for u in window(client, max(1, total - 25), total) if u > request["newest"]]
        if len(options) == 26 and total > 26:
            start = after_uid(client, total, request["newest"])
            options = window(client, start, min(total, start + 25))
    if client.untagged_responses.get("EXPUNGE"):
        raise ValueError()
    page = options[-25:] if initial or older else options[:25]
    messages = []
    skipped = 0
    for uid in page:
        rows = checked(client.uid("FETCH", str(uid), "(INTERNALDATE BODY.PEEK[]<0.262144>)"))
        meta, raw = next(row for row in rows if isinstance(row, tuple))
        try:
            item = parse_message(raw, request["mailbox"], validity, uid, meta)
        except (ValueError, LookupError, TypeError, UnicodeError, RecursionError):
            item = None
        if item is None:
            skipped += 1
        else:
            messages.append(item)
    return {"state": "ok", "messages": messages, "skipped": skipped, "validity": validity,
            "newest": max(page) if page and not older else request.get("newest") if same else None,
            "oldest": min(page) if page and (initial or older) else request.get("oldest") if same else None,
            "more": len(options) > len(page) if initial or older else request["more"],
            "pending": not older and not initial and len(options) > len(page)}


def main():
    request = json.load(sys.stdin)
    settings = request.pop("settings")
    if 'pickup_url' in settings:
        from email.message import EmailMessage
        messages, skipped = [], 0
        for item in pickup_read(settings['pickup_url'], request['alias']):
            mail = EmailMessage()
            mail['From'] = text(item.get('from') or item.get('sender') or 'Mailbox', 300).replace('\n', ' ')
            mail['Subject'] = text('Login verification code' if pickup_code(item, request['alias']) else item.get('subject') or 'Mail', 500).replace('\n', ' ')
            body = '\n'.join(str(item.get(k) or '') for k in ('text', 'body', 'html', 'content', 'code', 'otp', 'verificationCode', 'verification_code', 'email_code', 'emailCode', 'verify_code', 'verifyCode'))
            mail.set_content(pickup_text(body))
            timestamp = next((pickup_time(item[k]) for k in ('received_at', 'receivedAt', 'created_at', 'createdAt', 'timestamp', 'time', 'date') if k in item), None)
            if timestamp is not None:
                mail['Date'] = datetime.fromtimestamp(timestamp, timezone.utc).strftime('%a, %d %b %Y %H:%M:%S %z')
            parsed = parse_message(mail.as_bytes(), request['mailbox'], 'pickup', pickup_identity(item))
            if parsed:
                messages.append(parsed)
            else:
                skipped += 1
        return {'state': 'ok', 'messages': messages, 'skipped': skipped, 'more': False, 'pending': False}
    with imaplib.IMAP4_SSL(settings["host"], 993, ssl_context=ssl.create_default_context(), timeout=8) as client:
        try:
            client.login(settings["user"], settings["password"])
        except imaplib.IMAP4.error:
            return {"state": "denied"}
        return collect(client, request)


if __name__ == "__main__":
    try:
        print(json.dumps(main()))
    except Exception:
        print('{"state":"failed"}')
