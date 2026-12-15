"""Read administrator-configured mailbox pickup endpoints without login cookies."""
import hashlib
import json
import re
import time
from datetime import datetime, timezone
from email.utils import getaddresses
from html.parser import HTMLParser
from urllib.parse import parse_qsl, urlencode, urlparse, urlunparse
from urllib.request import HTTPRedirectHandler, Request, build_opener


class PickupText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts, self.ignore = [], 0

    def handle_starttag(self, tag, attrs):
        if tag in ('head', 'style', 'script'):
            self.ignore += 1

    def handle_endtag(self, tag):
        if tag in ('head', 'style', 'script'):
            self.ignore = max(0, self.ignore - 1)

    def handle_data(self, data):
        if not self.ignore:
            self.parts.append(data)


def pickup_text(value):
    parser = PickupText()
    parser.feed(str(value or ''))
    return ' '.join(parser.parts)


def pickup_time(value):
    try:
        if isinstance(value, (float, int)) or re.fullmatch(r'\d+(?:\.\d+)?', str(value)):
            number = float(value)
            return number / 1000 if number > 10_000_000_000 else number
        date = datetime.fromisoformat(str(value).replace('Z', '+00:00'))
        return date.replace(tzinfo=date.tzinfo or timezone.utc).timestamp()
    except (TypeError, ValueError, OverflowError):
        return None


def pickup_messages(value):
    if isinstance(value, list):
        return [message for item in value for message in pickup_messages(item)]
    if isinstance(value, dict):
        for key in ('messages', 'items', 'data'):
            if isinstance(value.get(key), (dict, list)):
                return pickup_messages(value[key])
        return [value]
    return [{'body': value}] if isinstance(value, str) else []


def pickup_identity(message):
    return hashlib.sha256(json.dumps(message, sort_keys=True, ensure_ascii=True).encode()).hexdigest()


def pickup_recipient(message, email):
    recipient = message.get('to') or message.get('recipient') or message.get('email')
    return not recipient or email.lower() in [address.lower() for _, address in getaddresses([str(recipient)])]


def pickup_code(message, email, after=None):
    if not pickup_recipient(message, email):
        return None
    timestamp = next((pickup_time(message[key]) for key in ('received_at', 'receivedAt', 'created_at', 'createdAt', 'timestamp', 'time', 'date') if key in message), None)
    if after and timestamp is not None and timestamp + 2 < after:
        return None
    fields = ('subject', 'text', 'body', 'html', 'content', 'code', 'verification_code', 'verificationCode', 'otp', 'email_code', 'emailCode', 'verify_code', 'verifyCode')
    text = pickup_text(' '.join(str(message.get(key) or '') for key in fields))
    if re.search(r'password reset|reset your password|重置密码|密码重置', text, re.I):
        return None
    contextual = set(re.findall(r'(?:verification\s*code|login\s*code|code|验证码|驗證碼)\D{0,80}(\d{6})(?!\d)', text, re.I))
    codes = contextual or set(re.findall(r'(?<!\d)\d{6}(?!\d)', text))
    return next(iter(codes)) if len(codes) == 1 else None


class PickupRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old, new = urlparse(req.full_url), urlparse(newurl)
        if (old.scheme, old.netloc) != (new.scheme, new.netloc):
            raise ValueError('pickup redirect')
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def pickup_fetch(url):
    with build_opener(PickupRedirect()).open(Request(url, headers={'Accept': 'application/json,text/html,text/plain'}), timeout=6) as response:
        raw = response.read(262145)
    if len(raw) > 262144:
        raise ValueError('pickup size')
    text = raw.decode('utf-8', errors='replace')
    try:
        return json.loads(text)
    except ValueError:
        return text


def pickup_read(url, email):
    parsed = urlparse(url)
    if parsed.scheme not in ('http', 'https') or not parsed.hostname or parsed.username or parsed.password:
        raise ValueError('pickup URL')
    query = dict(parse_qsl(parsed.query, keep_blank_values=True))
    urls = [urlunparse(parsed._replace(query=urlencode({**query, 'json': '1'})))]
    if '/messages/' in parsed.path:
        token = parsed.path.split('/messages/', 1)[1].split('/', 1)[0]
        urls.append(urlunparse(parsed._replace(path='/api/messages', query=urlencode({'email': email, 'token': token, 'limit': 20}))))
    urls.append(urlunparse(parsed._replace(query=urlencode({**query, '_otp_html': '1'}))))
    found, succeeded = {}, False
    for endpoint in urls:
        try:
            values = pickup_messages(pickup_fetch(endpoint))
            succeeded = True
            for value in values:
                if pickup_recipient(value, email):
                    found[pickup_identity(value)] = value
        except Exception:
            continue
    if not succeeded:
        raise ValueError('pickup unavailable')
    return list(found.values())


class PickupCursor:
    def __init__(self, url, email):
        self.url, self.email, self.started = url, email, time.time()
        self.old = {pickup_identity(m) for m in pickup_read(url, email)}
        self.used = set()

    def poll(self):
        fresh = [m for m in pickup_read(self.url, self.email) if pickup_identity(m) not in self.old]
        codes = {code for m in fresh if (code := pickup_code(m, self.email, self.started)) and code not in self.used}
        if len(codes) == 1:
            code = codes.pop()
            self.used.add(code)
            self.old.update(pickup_identity(m) for m in fresh)
            return code
        return None
