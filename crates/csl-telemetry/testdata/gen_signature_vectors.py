import hmac, hashlib, json, sys

secrets = {
    "ascii": "test-secret",
    "long-random": "k9Zq2vX7pLm4Rt8YwB3nHc6JfD1sGa0E5uVoKiTy",
    "unicode-secret": "sécret-κλειδί-🔑",
    "single-char": "k",
}
cases = [
    ("minimal-object", "ascii", "1700000000", '{"a":1}'),
    ("empty-object", "single-char", "1700000000", "{}"),
    ("empty-body", "ascii", "1700000123", ""),
    ("unicode-body", "unicode-secret", "1735689600",
     '{"protocol":1,"display_name":"Zoë — 日本語 \U0001F3AF","note":"café"}'),
    ("unicode-body-literal-utf8", "long-random", "1735689601",
     '{"name":"Ünïcödé 🎯 日本語","escaped":"\\u00e9\\n\\t\\"q\\""}'),
    ("whitespace-and-newlines", "long-random", "1700000999",
     '{\n  "protocol": 1,\n  "events": [ ]\n}\n'),
    ("telemetry-like", "long-random", "1764000000",
     json.dumps({"protocol": 1, "server_id": "0198a2b4-7c3d-7e11-8a52-3f1d9c0b7a10",
                 "plugin_version": "csl-telemetry/1.0.0 (Oxide)", "events": [
                     {"event_id": "0198a2b4-7c3d-7e11-8a52-3f1d9c0b7a11", "seq": 1,
                      "occurred_at": 1764000000000, "kind": {"type": "round_started", "round": 1}}]},
               separators=(",", ":"), ensure_ascii=False)),
    ("large-timestamp", "ascii", "4102444800", '{"x":"y"}'),
    ("zero-timestamp", "ascii", "0", '{"x":"y"}'),
    ("large-body", "long-random", "1700000000", '{"pad":"' + "abcdefghij" * 600 + '"}'),
]
out = []
for name, sk, ts, body in cases:
    secret = secrets[sk]
    sig = "v1=" + hmac.new(secret.encode(), (ts + ".").encode() + body.encode(), hashlib.sha256).hexdigest()
    out.append({"name": name, "secret": secret, "secret_hex": secret.encode().hex(),
                "timestamp": ts, "body": body, "signature": sig})
doc = {
    "description": "HMAC-SHA256 signature vectors. signature = 'v1=' + lowercase hex(HMAC-SHA256(utf8(secret), utf8(timestamp + '.' + body))). Generated independently with Python hmac/hashlib (crates/csl-telemetry/testdata/gen_signature_vectors.py). Rust asserts these in csl-telemetry; the C# plugin self-test (csl.selftest) asserts the same.",
    "vectors": out,
}
with open(sys.argv[1], "w", encoding="utf-8") as f:
    json.dump(doc, f, ensure_ascii=False, indent=2)
    f.write("\n")
