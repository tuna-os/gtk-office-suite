"""The person at the browser, for the live tests: signs in on a Matrix
Authentication Service page and agrees to whatever it asks, for a throwaway
account only. Usage: approve.py URL USER PASSWORD [DEVICE_CODE]"""

import sys
import urllib.parse
import urllib.request
from html.parser import HTMLParser
from http.cookiejar import CookieJar


class Forms(HTMLParser):
    def __init__(self):
        super().__init__()
        self.forms = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "form":
            method = (attrs.get("method") or "get").lower()
            form = {"action": attrs.get("action"), "method": method, "fields": {}}
            self.forms.append(form)
        elif tag in ("input", "button") and self.forms and attrs.get("name"):
            # The first button is the one that agrees.
            self.forms[-1]["fields"].setdefault(attrs["name"], attrs.get("value") or "")


def main(url, user, password, code=""):
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(CookieJar()))
    page = opener.open(url, timeout=30)
    for _ in range(8):
        here, text = page.geturl(), page.read().decode(errors="replace")
        parser = Forms()
        parser.feed(text)
        # Signing out is on every page once signed in.
        forms = [f for f in parser.forms if "logout" not in (f["action"] or "")]
        # Back at the app, or nothing left to agree to.
        if not forms:
            return
        form = forms[0]
        fields = form["fields"]
        if "password" in fields:
            fields.update(username=user, password=password)
        if "code" in fields and code:
            fields["code"] = code
        target = urllib.parse.urljoin(here, form["action"] or here)
        data = urllib.parse.urlencode(fields)
        if form["method"] == "get":
            page = opener.open(target.split("?")[0] + "?" + data, timeout=30)
        else:
            page = opener.open(target, data.encode(), timeout=30)
    sys.exit(f"still asking at {page.geturl()}")


main(*sys.argv[1:])
