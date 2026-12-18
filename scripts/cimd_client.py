"""The smoke test's Client ID Metadata Document client: a client identified by
the URL of scripts/fixtures/cimd-smoke-client.json on GitHub, proving itself at
/token with private_key_jwt (Ed25519).

The private key below is PUBLIC ON PURPOSE. It authenticates nothing but this
test client, whose only redirect URI is a loopback callback on the machine
that runs the smoke test, so holding it lets nobody receive another person's
authorization code. Pure Python (RFC 8032), so the smoke job needs no
packages.
"""
import base64, hashlib, json, secrets, time

CLIENT_ID = "https://raw.githubusercontent.com/everruns/styk/main/scripts/fixtures/cimd-smoke-client.json"
REDIRECT_URI = "http://127.0.0.1:8976/callback"
ASSERTION_TYPE = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
SEED = bytes.fromhex("5f7a0d1b3c9e2f4a6b8c0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c")
KID = "smoke-1"

# ---- Ed25519 (RFC 8032 §5.1), signing only ----
_p = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_d = -121665 * pow(121666, _p - 2, _p) % _p
_I = pow(2, (_p - 1) // 4, _p)


def _xrecover(y):
    xx = (y * y - 1) * pow(_d * y * y + 1, _p - 2, _p)
    x = pow(xx, (_p + 3) // 8, _p)
    if (x * x - xx) % _p:
        x = x * _I % _p
    return _p - x if x % 2 else x


_By = 4 * pow(5, _p - 2, _p) % _p
_B = (_xrecover(_By), _By, 1, _xrecover(_By) * _By % _p)


def _add(P, Q):
    A = (P[1] - P[0]) * (Q[1] - Q[0]) % _p
    B = (P[1] + P[0]) * (Q[1] + Q[0]) % _p
    C = 2 * P[3] * Q[3] * _d % _p
    D = 2 * P[2] * Q[2] % _p
    E, F, G, H = B - A, D - C, D + C, B + A
    return (E * F % _p, G * H % _p, F * G % _p, E * H % _p)


def _mul(s, P):
    Q = (0, 1, 1, 0)
    while s:
        if s & 1:
            Q = _add(Q, P)
        P = _add(P, P)
        s >>= 1
    return Q


def _encode(P):
    zi = pow(P[2], _p - 2, _p)
    x, y = P[0] * zi % _p, P[1] * zi % _p
    return int.to_bytes(y | ((x & 1) << 255), 32, "little")


def _h(*parts):
    return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little")


def _keys(seed):
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], "little")
    a &= (1 << 254) - 8
    a |= 1 << 254
    return a, h[32:], _encode(_mul(a, _B))


def sign(msg, seed=SEED):
    a, prefix, pub = _keys(seed)
    r = _h(prefix, msg) % _L
    R = _encode(_mul(r, _B))
    k = _h(R, pub, msg) % _L
    return R + int.to_bytes((r + k * a) % _L, 32, "little")


def b64(b):
    return base64.urlsafe_b64encode(b).rstrip(b"=").decode()


def public_jwk():
    return {"kty": "OKP", "crv": "Ed25519", "x": b64(_keys(SEED)[2]), "kid": KID, "use": "sig", "alg": "EdDSA"}


def assertion(issuer, lifetime=60):
    """A fresh client assertion for `issuer` (styk's origin)."""
    now = int(time.time())
    header = {"alg": "EdDSA", "typ": "client-authentication+jwt", "kid": KID}
    claims = {"iss": CLIENT_ID, "sub": CLIENT_ID, "aud": issuer, "iat": now,
              "exp": now + lifetime, "jti": secrets.token_urlsafe(16)}
    signing_input = b64(json.dumps(header).encode()) + "." + b64(json.dumps(claims).encode())
    return signing_input + "." + b64(sign(signing_input.encode()))


def document():
    return {
        "client_id": CLIENT_ID,
        "client_name": "Styk smoke test",
        "client_uri": "https://github.com/everruns/styk",
        "logo_uri": "https://raw.githubusercontent.com/everruns/styk/main/crates/styk-server/assets/brand/icon-180.png",
        "redirect_uris": [REDIRECT_URI],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_methods_supported": ["private_key_jwt"],
        "token_endpoint_auth_signing_alg": "EdDSA",
        "jwks": {"keys": [public_jwk()]},
        "application_type": "native",
    }


if __name__ == "__main__":
    # Regenerate the fixture: python3 scripts/cimd_client.py > scripts/fixtures/cimd-smoke-client.json
    print(json.dumps(document(), indent=2))
