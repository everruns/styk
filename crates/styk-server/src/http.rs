//! Response helpers (wasm32 / worker).

use worker::*;

pub fn json(v: &serde_json::Value) -> Result<Response> {
    let mut res = Response::from_json(v)?;
    res.headers_mut().set("cache-control", "no-store")?;
    Ok(res)
}

pub fn json_status(v: &serde_json::Value, status: u16) -> Result<Response> {
    Ok(json(v)?.with_status(status))
}

/// Metadata documents are public and cacheable, unlike everything else here.
pub fn json_cached(v: &serde_json::Value, seconds: u64) -> Result<Response> {
    let mut res = Response::from_json(v)?;
    let headers = res.headers_mut();
    headers.set("cache-control", &format!("public, max-age={seconds}"))?;
    headers.set("access-control-allow-origin", "*")?;
    Ok(res)
}

/// Content Security Policy for every page Styk renders itself: the landing
/// page, the consent screen, error pages. Nothing frames them (a page that
/// framed the consent screen and drew its own chrome around it would be a
/// phishing kit on the right domain), and they load nothing from anywhere
/// else. No `form-action`: the consent form's answer is a redirect to the MCP
/// client, and browsers apply `form-action` to where a submission redirects.
///
/// Two scripts run, each allowed by its hash and nothing else:
/// [`HANDLE_SUGGEST_JS`] and [`ROOM_PICKER_JS`]. `connect-src 'self'` lets
/// the room picker ask Styk for matches, and nowhere else.
pub const PAGE_CSP: &str =
    "default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'; \
     script-src 'sha256-2hqYQ9YPDU2G0uYtP2OUSU4MvU7IzHpqYZalvpxUUrw=' 'sha256-r3XQ0/3P2b4YWNmTiBba0PdsJWOSrBp3iL/UztOzIg4='; \
     connect-src 'self'; frame-ancestors 'none'; base-uri 'none'";

/// Fills a handle field from a name field as a person types the name, until
/// they type in the handle themselves (`<input data-handle-from="name-id">`).
/// It is only a suggestion; the server checks the handle, and the form works
/// without it. Its hash is in [`PAGE_CSP`]; change one, change both (a test
/// checks).
pub const HANDLE_SUGGEST_JS: &str = r#"document.querySelectorAll("input[data-handle-from]").forEach(function(h){var n=document.getElementById(h.dataset.handleFrom);if(!n)return;var auto=!h.value;h.addEventListener("input",function(){auto=!h.value});n.addEventListener("input",function(){if(auto)h.value=n.value.toLowerCase().replace(/[^a-z0-9]+/g,"-").replace(/^-/,"").slice(0,32).replace(/-$/,"")})});"#;

/// The `<script>` element for [`HANDLE_SUGGEST_JS`].
pub fn handle_suggest_script() -> String {
    format!("<script>{HANDLE_SUGGEST_JS}</script>")
}

/// The room picker (`styk_core::room_picker`): as a person types, asks
/// `data-src` for matching rooms and turns a pick into a chip, a checked
/// `ch` checkbox. Unticking a chip removes it. Without it the text box still
/// takes names, so the form works. Its hash is in [`PAGE_CSP`] (a test checks).
pub const ROOM_PICKER_JS: &str = r##"document.querySelectorAll("[data-room-picker]").forEach(function(p){var box=p.querySelector(".pick-box"),inp=box.querySelector("input[name=rooms]"),list=p.querySelector("[role=listbox]"),t,seq=0,act=-1,items=[];function picked(){return Array.prototype.map.call(box.querySelectorAll("input[name=ch]:checked"),function(c){return c.value})}function close(){list.hidden=true;inp.setAttribute("aria-expanded","false");inp.removeAttribute("aria-activedescendant");act=-1}function add(n){if(picked().indexOf(n)<0){var l=document.createElement("label"),c=document.createElement("input"),x=document.createElement("span");l.className="tag";c.type="checkbox";c.name="ch";c.value=n;c.checked=true;x.className="tag-x";x.setAttribute("aria-hidden","true");x.textContent="×";l.appendChild(c);l.appendChild(document.createTextNode("#"+n));l.appendChild(x);box.insertBefore(l,inp)}inp.value="";close();inp.focus()}function mark(i){act=i;list.querySelectorAll("[role=option]").forEach(function(o,j){o.setAttribute("aria-selected",j===i?"true":"false");if(j===i){inp.setAttribute("aria-activedescendant",o.id);o.scrollIntoView({block:"nearest"})}})}function line(c,s){var li=document.createElement("li");li.className=c;li.textContent=s;list.appendChild(li)}function show(r){list.textContent="";items=r.rooms;items.forEach(function(it,i){var li=document.createElement("li"),m=document.createElement("span");li.id="pick-o"+i;li.setAttribute("role","option");li.setAttribute("aria-selected","false");li.textContent="#"+it.name;if(it.private){m.className="meta";m.textContent="invite-only";li.appendChild(m)}li.addEventListener("mousedown",function(e){e.preventDefault();add(it.name)});list.appendChild(li)});if(!items.length)line("none",inp.value.trim()?"No room matches":"No other rooms");if(r.more)line("none","Keep typing to narrow it down");list.hidden=false;inp.setAttribute("aria-expanded","true");act=-1;if(items.length&&inp.value.trim())mark(0)}function load(){var n=++seq;fetch(p.dataset.src+"?q="+encodeURIComponent(inp.value.trim())+"&not="+encodeURIComponent(picked().join(",")),{headers:{accept:"application/json"}}).then(function(r){return r.ok?r.json():null}).then(function(r){if(r&&n===seq&&document.activeElement===inp)show(r)}).catch(function(){})}inp.addEventListener("input",function(){clearTimeout(t);t=setTimeout(load,150)});inp.addEventListener("focus",load);inp.addEventListener("blur",close);inp.addEventListener("keydown",function(e){var k=items.length;if(e.key==="ArrowDown"||e.key==="ArrowUp"){e.preventDefault();if(list.hidden){load();return}if(k)mark(e.key==="ArrowDown"?(act+1)%k:(act<1?k-1:act-1))}else if(e.key==="Enter"){if(!list.hidden&&act>=0){e.preventDefault();add(items[act].name)}else if(inp.value.trim())e.preventDefault()}else if(e.key==="Escape"){close()}else if(e.key==="Backspace"&&!inp.value){var c=box.querySelectorAll(".tag");if(c.length)c[c.length-1].remove()}});box.addEventListener("change",function(e){if(e.target.name==="ch"&&!e.target.checked){e.target.parentNode.remove();inp.focus()}});box.addEventListener("mousedown",function(e){if(e.target===box){e.preventDefault();inp.focus()}})});"##;

/// The `<script>` element for [`ROOM_PICKER_JS`].
pub fn room_picker_script() -> String {
    format!("<script>{ROOM_PICKER_JS}</script>")
}

/// Attributes for a handle `<input>`, so the browser refuses a bad handle
/// before the form is sent. Capitals and a leading `@` pass: the server
/// normalizes them away.
pub fn handle_input_attrs() -> &'static str {
    concat!(
        "minlength=\"3\" maxlength=\"33\" pattern=\"@?[A-Za-z0-9]+([_\\-][A-Za-z0-9]+)*\" ",
        "title=\"3 to 32 characters: letters, digits, and single - or _ between them\" ",
        "autocomplete=\"off\" autocapitalize=\"none\" spellcheck=\"false\""
    )
}

/// Referrer policy for the same pages. Not `no-referrer`: under that policy a
/// browser sends `Origin: null` on every form POST, and the consent form and
/// the review UI's POSTs are accepted only with Styk's own `Origin`.
/// `same-origin` keeps the referrer inside Styk and sends nothing to anyone
/// else, which is all `no-referrer` was for.
pub const PAGE_REFERRER_POLICY: &str = "same-origin";

/// A brand asset compiled into the Worker (`assets/brand/`): public,
/// cacheable for a day, and readable cross-origin, since an MCP client fetches
/// the server icon from its own origin.
pub fn asset(body: &[u8], content_type: &str) -> Result<Response> {
    let mut res = Response::from_bytes(body.to_vec())?;
    let h = res.headers_mut();
    h.set("content-type", content_type)?;
    h.set("cache-control", "public, max-age=86400")?;
    h.set("access-control-allow-origin", "*")?;
    h.set("x-content-type-options", "nosniff")?;
    // An SVG opened on its own is a document; it gets to run nothing.
    h.set(
        "content-security-policy",
        "default-src 'none'; style-src 'unsafe-inline'",
    )?;
    Ok(res)
}

pub fn html_status(body: &str, status: u16) -> Result<Response> {
    let mut res = Response::from_html(body)?.with_status(status);
    let h = res.headers_mut();
    h.set("cache-control", "no-store")?;
    h.set("content-security-policy", PAGE_CSP)?;
    h.set("referrer-policy", PAGE_REFERRER_POLICY)?;
    Ok(res)
}

pub fn oauth_error(error: &str, description: &str, status: u16) -> Result<Response> {
    json_status(
        &serde_json::json!({ "error": error, "error_description": description }),
        status,
    )
}

pub fn redirect(location: &str) -> Result<Response> {
    redirect_status(location, 302, None)
}

pub fn redirect_status(location: &str, status: u16, set_cookie: Option<&str>) -> Result<Response> {
    let mut res = Response::empty()?.with_status(status);
    let headers = res.headers_mut();
    headers.set("location", location)?;
    headers.set("cache-control", "no-store")?;
    if let Some(c) = set_cookie {
        headers.set("set-cookie", c)?;
    }
    Ok(res)
}

/// Redirect back to an already-validated redirect_uri carrying an OAuth error.
pub fn redirect_oauth_error(
    redirect_uri: &str,
    iss: &str,
    error: &str,
    description: &str,
    state: Option<&str>,
) -> Result<Response> {
    let mut url = Url::parse(redirect_uri).map_err(|e| Error::RustError(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("error", error);
        q.append_pair("error_description", description);
        if let Some(s) = state {
            q.append_pair("state", s);
        }
        // RFC 9207: name the issuer on errors too.
        q.append_pair("iss", iss);
    }
    redirect(url.as_str())
}

pub fn header(req: &Request, name: &str) -> Option<String> {
    req.headers().get(name).ok().flatten()
}

pub fn query_param(req: &Request, key: &str) -> Option<String> {
    let url = req.url().ok()?;
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use styk_core::crypto::{b64_standard, sha256_hex};

    #[test]
    fn the_csp_allows_exactly_the_page_scripts() {
        for js in [HANDLE_SUGGEST_JS, ROOM_PICKER_JS] {
            let hex = sha256_hex(js);
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            assert!(PAGE_CSP.contains(&format!("'sha256-{}'", b64_standard(&bytes))));
        }
        assert_eq!(PAGE_CSP.matches("'sha256-").count(), 2);
    }
}
