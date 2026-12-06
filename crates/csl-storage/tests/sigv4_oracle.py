"""TEST ONLY: independent SigV4 query-string verifier for presigned S3/R2 URLs.

moto does not verify presigned-URL signatures, so the emulator tests cannot prove on their own
that a PUT with the wrong `Content-Length` is rejected (SEC-006). This script recomputes the
signature with botocore (AWS's reference implementation) for a request carrying the given
headers and compares it with the URL's `X-Amz-Signature`: exactly what S3/R2 do server side.

Usage: python -I sigv4_oracle.py METHOD URL ACCESS_KEY SECRET [name:value ...]
Exit status 0 = the signature is valid for these headers, 1 = mismatch, 2 = usage error.
"""

import sys
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

from botocore.auth import S3SigV4QueryAuth
from botocore.awsrequest import AWSRequest
from botocore.credentials import Credentials


def main(argv):
    if len(argv) < 5:
        print(__doc__, file=sys.stderr)
        return 2
    method, url, access_key, secret = argv[1:5]
    headers = {}
    for h in argv[5:]:
        name, value = h.split(":", 1)
        headers[name] = value

    parts = urlsplit(url)
    query = parse_qsl(parts.query, keep_blank_values=True)
    params = dict(query)
    expected = params["X-Amz-Signature"]
    _, _, region, service, _ = params["X-Amz-Credential"].split("/")
    operation = [(k, v) for k, v in query if not k.startswith("X-Amz-")]
    base = urlunsplit((parts.scheme, parts.netloc, parts.path, urlencode(operation), ""))

    request = AWSRequest(method=method, url=base, headers=headers)
    request.context["timestamp"] = params["X-Amz-Date"]
    auth = S3SigV4QueryAuth(
        Credentials(access_key, secret), service, region, expires=int(params["X-Amz-Expires"])
    )
    # The steps of SigV4Auth.add_auth, minus "timestamp = now".
    auth._modify_request_before_signing(request)
    canonical = auth.canonical_request(request)
    signature = auth.signature(auth.string_to_sign(request, canonical), request)
    signed = dict(parse_qsl(urlsplit(request.url).query)).get("X-Amz-SignedHeaders")

    ok = signature == expected and signed == params["X-Amz-SignedHeaders"]
    print(f"signed_headers={signed} match={ok}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
