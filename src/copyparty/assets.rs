//! Embedded copyparty web assets, dynamic SVG icons, and HTML page renderers.

use super::config::{CopypartyConfig, Perms};
use super::state::{ActiveTransfer, ShareRecord};
use super::vfs::{html_escape, humansize, json_hesc, percent_encode_path, xml_escape};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;

include!(concat!(env!("OUT_DIR"), "/copyparty_web/manifest.rs"));

pub fn find_asset(route: &str) -> Option<&'static EmbeddedAsset> {
    EMBEDDED_ASSETS.iter().find(|a| a.route == route)
}

pub fn decode_asset_bytes(asset: &EmbeddedAsset, client_accepts_gzip: bool) -> (Vec<u8>, bool) {
    if asset.gzipped && !client_accepts_gzip {
        let mut out = Vec::new();
        if GzDecoder::new(asset.bytes).read_to_end(&mut out).is_ok() {
            return (out, false);
        }
    }
    (asset.bytes.to_vec(), asset.gzipped)
}

/// Deterministic HSV-colored SVG icon matching copyparty's `ico.py`.
pub fn generate_svg_icon(ext_raw: &str) -> Vec<u8> {
    let ext: String = ext_raw
        .chars()
        .take(12)
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect();
    let label = if ext.is_empty() { "?" } else { ext.as_str() };
    let digest = Sha256::digest(label.as_bytes());
    let hue = (digest[2] as f64) / 256.0;
    let (r1, g1, b1) = hsv_to_rgb(hue, 1.0, 0.3);
    let (r2, g2, b2) = hsv_to_rgb(hue, 1.0, 1.0);
    let c1 = format!("{:02x}{:02x}{:02x}", r1, g1, b1);
    let c2 = format!("{:02x}{:02x}{:02x}", r2, g2, b2);
    let escaped = xml_escape(label);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <svg version=\"1.1\" viewBox=\"0 0 100 30\" xmlns=\"http://www.w3.org/2000/svg\"><g>\
         <rect width=\"100%\" height=\"100%\" fill=\"#{c1}\" />\
         <text x=\"50%\" y=\"50%\" dominant-baseline=\"middle\" text-anchor=\"middle\" \
         fill=\"#{c2}\" font-family=\"monospace\" font-size=\"14px\" style=\"letter-spacing:.5px\">{escaped}</text>\
         </g></svg>\n"
    )
    .into_bytes()
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

pub struct BrowserRow {
    pub lead: String,
    pub href: String,
    pub name: String,
    pub sz: u64,
    pub ext: String,
    pub dt: String,
    pub ts: u64,
}

pub fn build_cgv1_json(cfg: &CopypartyConfig, can_del: bool, can_mv: bool, can_zip: bool, have_index: bool) -> String {
    let v = json!({
        "SPINNER": " ",
        "s_name": cfg.browser_title,
        "idp_login": "",
        "have_up2k_idx": have_index,
        "have_acode": false,
        "have_c2flac": false,
        "have_c2wav": false,
        "have_shr": if cfg.enable_shares { &cfg.shr_prefix } else { "" },
        "shr_who": match cfg.shr_who {
            super::config::ShareWho::Disabled => "",
            super::config::ShareWho::Auth => "auth",
            super::config::ShareWho::Admin => "a",
        },
        "have_zip": can_zip,
        "have_zls": false,
        "have_mv": can_mv,
        "have_del": can_del,
        "have_unpost": 0,
        "have_emp": 0,
        "md_no_br": 0,
        "ext_th": {},
        "sb_lg": "y",
        "sb_md": "y",
        "sba_md": "",
        "sba_lg": "",
        "nohtml": false,
        "rw_edit": "md,txt",
        "txt_ext": "txt log md conf cfg ini toml yaml yml json xml csv rs py js ts css html",
        "def_hcols": [],
        "unlist0": "",
        "see_dots": cfg.enable_dots,
        "dqdel": false,
        "dlni": false,
        "dgrid": false,
        "dgsel": false,
        "dnsort": false,
        "dhsortn": 2,
        "dsort": "href",
        "dcrop": "y",
        "dth3x": "n",
        "drcm": "yy",
        "dvol": 50,
        "idxh": 0,
        "dutc": !cfg.localtime,
        "dfszf": "1",
        "dgauto": 0,
        "themes": 6,
        "turbolvl": 0,
        "nosubtle": false,
        "u2j": 2,
        "u2sz": "64,96",
        "u2ts": "c",
        "u2ow": 0,
        "frand": false,
        "lifetime": 0,
        "u2sort": "s"
    });
    json_hesc(&v.to_string())
}

pub fn build_js_ls_cfg(cfg: &CopypartyConfig, have_index: bool) -> Value {
    json!({
        "idx": have_index,
        "itag": false,
        "dlni": false,
        "dgrid": false,
        "dnsort": false,
        "dhsortn": 2,
        "dsort": "href",
        "dcrop": "y",
        "dth3x": "n",
        "u2ts": "c",
        "shr_who": match cfg.shr_who {
            super::config::ShareWho::Disabled => "",
            super::config::ShareWho::Auth => "auth",
            super::config::ShareWho::Admin => "a",
        },
        "frand": false,
        "lifetime": 0,
        "unlist": "",
        "sb_lg": "y",
        "sb_md": "y",
        "rw_edit": "md,txt"
    })
}

#[allow(clippy::too_many_arguments)]
pub fn render_browser_html(
    cfg: &CopypartyConfig,
    nonce: &str,
    ts: &str,
    vpath: &str,
    user: &str,
    perms: Perms,
    lang: &str,
    url_suf: &str,
    srv_info: &str,
    rows: &[BrowserRow],
    ls0_json: Option<&str>,
    logues: &[String; 2],
    readmes: &[String; 2],
    doc: Option<&str>,
) -> String {
    let title = html_escape(&format!("{} {}", cfg.browser_title, vpath));
    let mut vpnodes_html = String::from("<a href=\"/\">/</a>");
    let mut acc = String::new();
    for seg in vpath.split('/').filter(|s| !s.is_empty()) {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        vpnodes_html.push_str(&format!(
            "<a href=\"/{}/\">{}</a>",
            percent_encode_path(&acc),
            html_escape(seg)
        ));
    }

    let mut tbody = String::new();
    for f in rows {
        tbody.push_str(&format!(
            "<tr><td>{}</td><td><a href=\"{}\">{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            f.lead,
            html_escape(&f.href),
            html_escape(&f.name),
            f.sz,
            html_escape(&f.ext),
            html_escape(&f.dt)
        ));
    }

    let act_cls = if ls0_json.is_some() { "" } else { " act" };
    let doc_html = match doc {
        Some(d) => format!("<div id=\"bdoc\"><pre>{}</pre></div>", html_escape(d)),
        None => "<div id=\"bdoc\"></div>".to_string(),
    };

    let cgv1 = build_cgv1_json(
        cfg,
        perms.delete && cfg.enable_del,
        perms.move_ && cfg.enable_mv,
        cfg.enable_zip,
        cfg.enable_index,
    );
    let cgv_obj = json!({
        "ls0": ls0_json.and_then(|s| serde_json::from_str::<Value>(s).ok()),
        "acct": user,
        "perms": perms.to_vec(),
        "readmes": readmes,
    });
    let cgv_str = json_hesc(&cgv_obj.to_string());
    let logues_str = json_hesc(&json!(logues).to_string());
    let ls0_js = ls0_json.map(json_hesc).unwrap_or_else(|| "null".to_string());
    let tl_tag = if lang != "eng" {
        format!("<script nonce=\"{nonce}\" src=\"/.cpr/w/tl/{lang}.js?_={ts}\"></script>\n")
    } else {
        String::new()
    };
    let have_tags_idx = if cfg.enable_index { 1 } else { 0 };
    let url_suf_esc = html_escape(url_suf);
    let theme = html_escape(&cfg.theme);

    format!(
        "<!DOCTYPE html>\n\
<html id=\"ht_brw\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<title>{title}</title>\n\
<meta http-equiv=\"X-UA-Compatible\" content=\"IE=edge\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8, minimum-scale=0.6\">\n\
<meta name=\"theme-color\" content=\"#333\">\n\
<link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\n\
<link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/browser.css?_={ts}\">\n\
</head>\n\
<body>\n\
<div id=\"ops\"></div>\n\
<div id=\"op_search\" class=\"opview\">\n\
<div id=\"srch_form\" class=\"opbox\"></div>\n\
<div id=\"srch_q\"></div>\n\
</div>\n\
<div id=\"op_player\" class=\"opview opbox opwide\"></div>\n\
<div id=\"op_bup\" class=\"opview opbox{act_cls}\">\n\
<div id=\"u2err\"></div>\n\
<form method=\"post\" enctype=\"multipart/form-data\" accept-charset=\"utf-8\" action=\"{url_suf_esc}\">\n\
<input type=\"hidden\" name=\"act\" value=\"bput\" />\n\
<input type=\"file\" name=\"f\" multiple /><br />\n\
<input type=\"submit\" value=\"start upload\">\n\
</form>\n\
<a id=\"bbsw\" href=\"?b=u\" rel=\"nofollow\"><br />switch to basic browser</a>\n\
</div>\n\
<div id=\"op_mkdir\" class=\"opview opbox{act_cls}\">\n\
<form method=\"post\" enctype=\"multipart/form-data\" accept-charset=\"utf-8\" action=\"{url_suf_esc}\">\n\
<input type=\"hidden\" name=\"act\" value=\"mkdir\" />\n\
&#128194;<input type=\"text\" name=\"name\" class=\"i\" placeholder=\"awesome mix vol.1\">\n\
<input type=\"submit\" value=\"make directory\">\n\
</form>\n\
</div>\n\
<div id=\"op_new_md\" class=\"opview opbox\">\n\
<form method=\"post\" enctype=\"multipart/form-data\" accept-charset=\"utf-8\" action=\"{url_suf_esc}\">\n\
<input type=\"hidden\" name=\"act\" value=\"new_md\" />\n\
&#128221;<input type=\"text\" name=\"name\" class=\"i\" placeholder=\"weekend-plans\">\n\
<input type=\"submit\" value=\"new file\">\n\
</form>\n\
<span id=\"new_mdi\"></span>\n\
</div>\n\
<div id=\"op_msg\" class=\"opview opbox{act_cls}\">\n\
<form method=\"post\" enctype=\"application/x-www-form-urlencoded\" accept-charset=\"utf-8\" action=\"{url_suf_esc}\">\n\
&#128223;<input type=\"text\" name=\"msg\" class=\"i\" placeholder=\"lorem ipsum dolor sit amet\">\n\
<input type=\"submit\" value=\"send msg to srv log\">\n\
</form>\n\
</div>\n\
<div id=\"op_unpost\" class=\"opview opbox\"></div>\n\
<div id=\"op_up2k\" class=\"opview\"></div>\n\
<div id=\"op_cfg\" class=\"opview opbox opwide\"></div>\n\
<h1 id=\"path\">\n\
<a href=\"#\" id=\"entree\">&#127794;</a>\n\
{vpnodes_html}\n\
</h1>\n\
<div id=\"tree\"></div>\n\
<div id=\"wrap\">\n\
{doc_html}\n\
<div id=\"pro\" class=\"logue\"></div>\n\
<table id=\"files\">\n\
<thead><tr>\n\
<th name=\"lead\"><span>c</span></th>\n\
<th name=\"href\"><span>File Name</span></th>\n\
<th name=\"sz\" sort=\"int\"><span>Size</span></th>\n\
<th name=\"ext\"><span>T</span></th>\n\
<th name=\"ts\"><span>Date</span></th>\n\
</tr></thead>\n\
<tbody>\n\
{tbody}\
</tbody></table>\n\
<div id=\"epi\" class=\"logue\"></div>\n\
<h2 id=\"wfp\"><a href=\"/?h\" id=\"goh\">control-panel</a></h2>\n\
<p id=\"js_bork\">Looks like javascript is broken; see \"csp nonce\" section in readme</p>\n\
<a href=\"#\" id=\"repl\">&pi;</a>\n\
</div>\n\
<div id=\"srv_info\"><span>{srv_info}</span></div>\n\
<div id=\"widget\"></div>\n\
<div id=\"rcm\" tabindex=\"0\"></div>\n\
<script nonce=\"{nonce}\">\n\
var SR = \"\",\n\
JS_NONCE = \"{nonce}\",\n\
CGV1 = {cgv1},\n\
CGV = {cgv_str},\n\
TS = \"{ts}\",\n\
dtheme = \"{theme}\",\n\
lang = \"{lang}\",\n\
dfavico = \"\",\n\
have_tags_idx = {have_tags_idx},\n\
logues = {logues_str},\n\
ls0 = {ls0_js},\n\
no_prism = true;\n\
var STG = window.localStorage;\n\
document.documentElement.className = (STG && STG.cpp_thm) || dtheme;\n\
</script>\n\
<script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\n\
{tl_tag}\
<script nonce=\"{nonce}\" src=\"/.cpr/w/baguettebox.js?_={ts}\"></script>\n\
<script nonce=\"{nonce}\" src=\"/.cpr/w/browser.js?_={ts}\"></script>\n\
<script nonce=\"{nonce}\" src=\"/.cpr/w/up2k.js?_={ts}\"></script>\n\
<script nonce=\"{nonce}\">\n\
Date.now();function jsldp(a,b){{2!=window[a]&&alert(\"FATAL ERROR: cannot load \"+b+\".js due to unreliable network or broken reverse-proxy; try CTRL-SHIFT-R\")}}\n\
jsldp(\"J_UTL\",\"util\");jsldp(\"J_BBX\",\"baguettebox\");jsldp(\"J_BRW\",\"browser\");jsldp(\"J_U2K\",\"up2k\");\n\
</script>\n\
</body></html>\n"
    )
}

pub fn render_browser2_html(
    cfg: &CopypartyConfig,
    vpath: &str,
    srv_info: &str,
    can_write: bool,
    rows: &[BrowserRow],
    url_suf: &str,
) -> String {
    let title = html_escape(&format!("{} {}", cfg.browser_title, vpath));
    let mut body = String::new();
    if !srv_info.is_empty() {
        body.push_str(&format!("<p><span>{srv_info}</span></p>\n"));
    }
    if can_write {
        body.push_str(&format!(
            "<form method=\"post\" enctype=\"multipart/form-data\" accept-charset=\"utf-8\" action=\"{}\">\
             <input type=\"hidden\" name=\"act\" value=\"bput\" />\
             <input type=\"file\" name=\"f\" multiple /><br />\
             <input type=\"submit\" value=\"start upload\" /></form><br />\n",
            html_escape(url_suf)
        ));
    }
    body.push_str("<table id=\"files\"><thead><tr><th>c</th><th>File Name</th><th>Size</th><th>Date</th></tr></thead><tbody>\n");
    body.push_str(&format!(
        "<tr><td></td><td><a href=\"../{}\">parent folder</a></td><td>-</td><td>-</td></tr>\n",
        html_escape(url_suf)
    ));
    for f in rows {
        body.push_str(&format!(
            "<tr><td>{}</td><td><a href=\"{}\">{}</a></td><td>{}</td><td>{}</td></tr>\n",
            f.lead,
            html_escape(&f.href),
            html_escape(&f.name),
            f.sz,
            html_escape(&f.dt)
        ));
    }
    let sep = if url_suf.is_empty() { "?" } else { "&amp;" };
    body.push_str(&format!(
        "</tbody></table>\n<h2><a href=\"/{}{sep}h\">control-panel</a></h2>\n",
        html_escape(url_suf)
    ));
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <style>html{{font-family:sans-serif}}td{{border:1px solid #999;border-width:1px 1px 0 0;padding:0 5px}}a{{display:block}}</style>\
         </head><body>{body}</body></html>\n"
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_splash_html(
    cfg: &CopypartyConfig,
    nonce: &str,
    ts: &str,
    user: &str,
    has_accounts: bool,
    rvols: &[String],
    wvols: &[String],
    avols: &[String],
    ups: &[ActiveTransfer],
    dls: &[ActiveTransfer],
    idx_stats: (usize, usize, usize),
    lang: &str,
    msg: Option<&str>,
) -> String {
    let doctitle = html_escape(&format!("{} — control panel", cfg.browser_title));
    let theme = html_escape(&cfg.theme);
    let user_block = if user == "*" {
        "<p id=\"b\">howdy stranger &nbsp; <small>(you're not logged in)</small></p>".to_string()
    } else {
        format!(
            "<a id=\"c\" href=\"/?pw=x\" class=\"logout\">logout</a>\
             <p><span id=\"m\">welcome back,</span> <strong id=\"un\">{}</strong></p>",
            html_escape(user)
        )
    };
    let msg_html = msg
        .map(|m| format!("<div id=\"msg\">{}</div>", html_escape(m)))
        .unwrap_or_default();

    let ups_html = if ups.is_empty() {
        String::new()
    } else {
        let mut rows = String::new();
        for u in ups {
            let pct = if u.total > 0 { u.done * 100 / u.total } else { 0 };
            rows.push_str(&format!(
                "<tr><td>{pct}%</td><td>{}</td><td><a href=\"{}\">{}</a></td><td>{}</td></tr>",
                humansize(u.done, true),
                html_escape(&u.vdir),
                html_escape(&u.vdir),
                html_escape(&u.filename)
            ));
        }
        format!("<h1 id=\"aa\">incoming files:</h1><table class=\"vols\"><thead><tr><th>%</th><th>rx</th><th>dir</th><th>file</th></tr></thead><tbody>{rows}</tbody></table>")
    };

    let dls_html = if dls.is_empty() {
        String::new()
    } else {
        let mut rows = String::new();
        for d in dls {
            let pct = if d.total > 0 { d.done * 100 / d.total } else { 0 };
            rows.push_str(&format!(
                "<tr><td>{pct}%</td><td>{}</td><td><a href=\"{}\">{}</a></td><td>{}</td></tr>",
                humansize(d.done, true),
                html_escape(&d.vdir),
                html_escape(&d.vdir),
                html_escape(&d.filename)
            ));
        }
        format!("<h1 id=\"ae\">active downloads:</h1><table class=\"vols\"><thead><tr><th>%</th><th>sent</th><th>dir</th><th>file</th></tr></thead><tbody>{rows}</tbody></table>")
    };

    let admin_html = if avols.is_empty() {
        String::new()
    } else {
        let mut vrows = String::new();
        for mp in avols {
            let esc_mp = html_escape(mp);
            vrows.push_str(&format!(
                "<tr><td><a href=\"{esc_mp}\">{esc_mp}</a></td><td><a class=\"s\" href=\"{esc_mp}?scan\">rescan</a></td><td>ready</td></tr>"
            ));
        }
        format!(
            "<h1>admin panel:</h1><table><tr><td><table class=\"num\">\
             <tr><td>indexed</td><td>{}</td></tr>\
             <tr><td>up2k-active</td><td>{}</td></tr>\
             <tr><td>shares</td><td>{}</td></tr>\
             </table></td><td><table class=\"vols\"><thead><tr><th>vol</th><th id=\"t\">action</th><th>status</th></tr></thead>\
             <tbody>{vrows}</tbody></table></td></tr></table>",
            idx_stats.0, idx_stats.1, idx_stats.2
        )
    };

    let rvol_html = if rvols.is_empty() {
        String::new()
    } else {
        let items: String = rvols
            .iter()
            .map(|mp| format!("<li><a href=\"{}\">{}</a></li>", html_escape(mp), html_escape(mp)))
            .collect();
        format!("<h1 id=\"f\">you can browse:</h1><ul>{items}</ul>")
    };
    let wvol_html = if wvols.is_empty() {
        String::new()
    } else {
        let items: String = wvols
            .iter()
            .map(|mp| format!("<li><a href=\"{}\">{}</a></li>", html_escape(mp), html_escape(mp)))
            .collect();
        format!("<h1 id=\"g\">you can upload to:</h1><ul>{items}</ul>")
    };

    let login_html = if has_accounts {
        let heading = if user == "*" { "login for more:" } else { "change account:" };
        format!(
            "<h1 id=\"l\">{heading}</h1><div>\
             <form id=\"lf\" method=\"post\" enctype=\"multipart/form-data\" action=\"/\">\
             <input type=\"hidden\" id=\"la\" name=\"act\" value=\"login\" />\
             <input type=\"text\" id=\"lu\" name=\"uname\" placeholder=\" username\" size=\"12\" />\
             <input type=\"password\" id=\"lp\" name=\"cppwd\" placeholder=\" password\" size=\"12\" />\
             <input type=\"hidden\" name=\"uhash\" id=\"uhash\" value=\"x\" />\
             <input type=\"submit\" id=\"ls\" value=\"login\" />\
             <div id=\"lm\"></div></form></div>"
        )
    } else {
        String::new()
    };

    let shares_link = if user != "*" && cfg.enable_shares {
        "<a id=\"y\" href=\"/?shares\">edit shares</a><br />"
    } else {
        ""
    };
    let logout_form = if user != "*" {
        format!(
            "<form method=\"post\" enctype=\"multipart/form-data\" action=\"/\">\
             <input type=\"hidden\" name=\"act\" value=\"logout\" />\
             <input type=\"submit\" id=\"lo\" value=\"logout &ldquo;{}&rdquo; everywhere\" /></form>",
            html_escape(user)
        )
    } else {
        String::new()
    };
    let tl_tag = if lang != "eng" {
        format!("<script nonce=\"{nonce}\" src=\"/.cpr/w/tl/{lang}.js?_={ts}\"></script>\n")
    } else {
        String::new()
    };

    format!(
        "<!DOCTYPE html><html id=\"ht_spl\"><head><meta charset=\"utf-8\">\
         <title>{doctitle}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <meta name=\"theme-color\" content=\"#333\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/splash.css?_={ts}\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\
         </head><body><div id=\"wrap\">\
         <a id=\"a\" href=\"/?h\" class=\"af\">refresh</a>\
         <a id=\"v\" href=\"/?hc\" class=\"af\">connect</a>\
         {user_block}{msg_html}{ups_html}{dls_html}{admin_html}{rvol_html}{wvol_html}{login_html}\
         <h1 id=\"cc\">other stuff:</h1><div class=\"agr\">\
         <a id=\"af\" href=\"/?ru\">show recent uploads</a><br />\
         {shares_link}\
         <a id=\"k\" href=\"/?reset\" class=\"r\">reset client settings</a><br />\
         {logout_form}</div></div>\
         <a href=\"#\" id=\"repl\">&pi;</a>\
         <span id=\"pb\"><span>powered by</span> <a href=\"https://github.com/9001/copyparty\">copyparty {}</a></span>\
         <script nonce=\"{nonce}\">\
         var SR=\"\",JS_NONCE=\"{nonce}\",lang=\"{lang}\",dfavico=\"\";\
         var STG=window.localStorage;document.documentElement.className=(STG&&STG.cpp_thm)||\"{theme}\";\
         document.getElementById('k').onclick=function(){{localStorage.clear();return true;}};\
         </script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\n\
         {tl_tag}\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/splash.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\">Date.now();function jsldp(a,b){{2!=window[a]&&alert(\"FATAL ERROR: cannot load \"+b+\".js\")}}jsldp(\"J_UTL\",\"util\");jsldp(\"J_SPL\",\"splash\");</script>\
         </body></html>\n",
        super::config::COPYPARTY_COMPAT_VERSION
    )
}

pub fn render_share_unlock_html(cfg: &CopypartyConfig, nonce: &str, ts: &str, share_path: &str, msg: Option<&str>) -> String {
    let doctitle = html_escape(&format!("{} — unlock share", cfg.browser_title));
    let theme = html_escape(&cfg.theme);
    let msg_html = msg
        .map(|m| format!("<div id=\"msg\">{}</div>", html_escape(m)))
        .unwrap_or_default();
    let act_path = html_escape(share_path);
    format!(
        "<!DOCTYPE html><html id=\"ht_spl\"><head><meta charset=\"utf-8\">\
         <title>{doctitle}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/splash.css?_={ts}\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\
         </head><body><div id=\"wrap\">{msg_html}\
         <h1 id=\"z\">unlock this share:</h1><div>\
         <form id=\"lf\" method=\"post\" enctype=\"multipart/form-data\" action=\"{act_path}\">\
         <input type=\"hidden\" id=\"la\" name=\"act\" value=\"share_login\" />\
         <input type=\"password\" id=\"lp\" name=\"cppwd\" placeholder=\" password\" />\
         <input type=\"submit\" id=\"ls\" value=\"Unlock\" />\
         <div id=\"lm\"></div></form></div></div>\
         <script nonce=\"{nonce}\">document.documentElement.className=(window.localStorage&&window.localStorage.cpp_thm)||\"{theme}\";</script>\
         </body></html>\n"
    )
}

pub fn render_shares_html(
    cfg: &CopypartyConfig,
    nonce: &str,
    ts: &str,
    rows: &[ShareRecord],
    now: u64,
    lang: &str,
) -> String {
    let doctitle = html_escape(&format!("{} — shares", cfg.browser_title));
    let theme = html_escape(&cfg.theme);
    let shr = html_escape(&format!("{}/", cfg.shr_prefix.trim_end_matches('/')));
    let dutc = if cfg.localtime { "false" } else { "true" };
    let mut tbody = String::new();
    for r in rows {
        let key_esc = html_escape(&r.key);
        let vp_esc = html_escape(&r.vpath);
        let pw_txt = if r.pw_hash.is_empty() { "--" } else { "yes" };
        let nf = if r.files.is_empty() {
            "---".to_string()
        } else {
            r.files.iter().map(|f| html_escape(f)).collect::<Vec<_>>().join("<br />")
        };
        let min_left = if r.expires_at == 0 {
            "inf".to_string()
        } else if r.expires_at < now {
            "dead".to_string()
        } else {
            format!("{:.1}", (r.expires_at - now) as f64 / 60.0)
        };
        let hr_left = if r.expires_at == 0 {
            "inf".to_string()
        } else if r.expires_at < now {
            "dead".to_string()
        } else {
            format!("{:.1}", (r.expires_at - now) as f64 / 3600.0)
        };
        tbody.push_str(&format!(
            "<tr><td><a href=\"{shr}{key_esc}/\">{key_esc}</a> <a href=\"{shr}{key_esc}/\">{key_esc}</a></td>\
             <td><a href=\"#\" k=\"{key_esc}\">delete</a></td>\
             <td>{pw_txt}</td>\
             <td><a href=\"/{vp_esc}\">/{vp_esc}</a></td>\
             <td>{}</td><td><div>{nf}</div></td><td>{}</td>\
             <td>{}</td><td>{}</td><td>{min_left}</td><td>{hr_left}</td><td></td></tr>\n",
            html_escape(&r.perms),
            html_escape(&r.owner),
            r.created_at,
            r.expires_at
        ));
    }
    let empty = if rows.is_empty() { "(you don't have any active shares btw)" } else { "" };
    format!(
        "<!DOCTYPE html><html lang=\"en\" id=\"ht_shr\"><head><meta charset=\"utf-8\">\
         <title>{doctitle}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <meta name=\"robots\" content=\"noindex, nofollow\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/shares.css?_={ts}\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\
         </head><body><div id=\"wrap\" class=\"terse\">\
         <a href=\"/?shares\">refresh</a> <a id=\"xpnd\" href=\"#\">files</a> <a href=\"/?h\">control-panel</a>\
         <span>axs = perms (read,write,get)</span> <span>nf = numFiles (0=dir)</span> <span>min/hrs = time left</span>\
         <table id=\"tab\"><thead><tr>\
         <th>sharekey</th><th>delete</th><th>pw</th><th>source</th><th>axs</th><th>nf</th>\
         <th>user</th><th>created</th><th>expires</th><th>min</th><th>hrs</th><th>set expiry time</th>\
         </tr></thead><tbody>{tbody}</tbody></table>{empty}</div>\
         <a href=\"#\" id=\"repl\">&pi;</a>\
         <script nonce=\"{nonce}\">\
         var SR=\"\",JS_NONCE=\"{nonce}\",shr=\"{shr}\",lang=\"{lang}\",dutc={dutc},dfavico=\"\";\
         var STG=window.localStorage;document.documentElement.className=(STG&&STG.cpp_thm)||\"{theme}\";\
         </script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/shares.js?_={ts}\"></script>\
         </body></html>\n"
    )
}

pub fn render_rups_html(cfg: &CopypartyConfig, nonce: &str, ts: &str, payload_json: &str, lang: &str) -> String {
    let doctitle = html_escape(&format!("{} — recent uploads", cfg.browser_title));
    let theme = html_escape(&cfg.theme);
    let dutc = if cfg.localtime { "false" } else { "true" };
    let v_js = json_hesc(payload_json);
    format!(
        "<!DOCTYPE html><html lang=\"en\" id=\"ht_rup\"><head><meta charset=\"utf-8\">\
         <title>{doctitle}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <meta name=\"robots\" content=\"noindex, nofollow\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/rups.css?_={ts}\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\
         </head><body><div id=\"wrap\">\
         <a href=\"#\" id=\"re\">refresh</a> <a href=\"/?h\">control-panel</a>\
         &nbsp; Filter: <input type=\"text\" id=\"filter\" size=\"20\" placeholder=\"documents/passwords\" />\
         &nbsp; <span id=\"hits\"></span><div id=\"tw\"></div></div>\
         <a href=\"#\" id=\"repl\">&pi;</a>\
         <script nonce=\"{nonce}\">\
         var SR=\"\",JS_NONCE=\"{nonce}\",lang=\"{lang}\",dutc={dutc},dfavico=\"\";\
         var STG=window.localStorage;document.documentElement.className=(STG&&STG.cpp_thm)||\"{theme}\";\
         </script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\">var V={v_js};</script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/rups.js?_={ts}\"></script>\
         </body></html>\n"
    )
}

pub fn render_svcs_html(cfg: &CopypartyConfig, nonce: &str, ts: &str, host: &str, lang: &str) -> String {
    let doctitle = html_escape(&format!("{} — connect", cfg.browser_title));
    let theme = html_escape(&cfg.theme);
    let ep = html_escape(host);
    let rip = html_escape(host.split(':').next().unwrap_or(host));
    let hport = host
        .rsplit_once(':')
        .map(|(_, p)| format!(":{p}"))
        .unwrap_or_default();
    let dav_section = if cfg.enable_dav {
        format!(
            "<h1>WebDAV</h1>\
             <div class=\"os win\"><p>rclone (recommended with WinFsp):</p>\
             <pre> rclone config create --obscure dbw-dav webdav url=http://{rip}{hport} vendor=owncloud user=USER pass=PASS\n rclone mount --vfs-cache-mode writes dbw-dav: W:</pre>\
             <p>Windows native WebDAV client:</p>\
             <pre> net use W: http://{ep}/ PASS /user:USER</pre></div>\
             <div class=\"os lin\"><p>rclone:</p>\
             <pre> rclone config create --obscure dbw-dav webdav url=http://{rip}{hport} vendor=owncloud user=USER pass=PASS\n rclone mount --vfs-cache-mode writes dbw-dav: /mnt/cp</pre></div>\
             <div class=\"os mac\"><p>Finder (Cmd+K):</p><pre> http://{ep}/</pre></div>"
        )
    } else {
        "<p>WebDAV is disabled in server config.</p>".to_string()
    };
    format!(
        "<!DOCTYPE html><html lang=\"en\" id=\"ht_svc\"><head><meta charset=\"utf-8\">\
         <title>{doctitle}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/splash.css?_={ts}\">\
         <link rel=\"stylesheet\" media=\"screen\" href=\"/.cpr/w/ui.css?_={ts}\">\
         </head><body><div id=\"wrap\" class=\"w\">\
         <div class=\"cn\"><p class=\"btns\"><a href=\"/\">browse files</a> // <a href=\"/?h\">control panel</a></p>\
         <div class=\"ossel\"><a id=\"swin\" href=\"#\">Windows</a> <a id=\"slin\" href=\"#\">Linux</a> <a id=\"smac\" href=\"#\">macOS</a></div></div>\
         <span id=\"qr\" hidden></span>\
         {dav_section}\
         <div class=\"os win\"><h1>ShareX</h1><pre class=\"dl\" name=\"copyparty.sxcu\"> {{ \"Version\": \"15.0.0\", \"Name\": \"copyparty\", \"RequestURL\": \"http://{ep}/\", \
         \"Headers\": {{ \"accept\": \"url\" }}, \"Body\": \"MultipartFormData\", \
         \"URL\": \"{{response}}\", \"RequestMethod\": \"POST\", \"FileFormName\": \"f\" }}</pre></div>\
         </div><a href=\"#\" id=\"repl\">&pi;</a>\
         <script nonce=\"{nonce}\">var SR=\"\",JS_NONCE=\"{nonce}\",lang=\"{lang}\",dfavico=\"\";\
         var STG=window.localStorage;document.documentElement.className=(STG&&STG.cpp_thm)||\"{theme}\";</script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/svcs.js?_={ts}\"></script>\
         </body></html>\n"
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_md_html(
    _cfg: &CopypartyConfig,
    nonce: &str,
    ts: &str,
    vpath: &str,
    markdown_raw: &str,
    edit: bool,
    lastmod_ms: u64,
    can_write: bool,
) -> String {
    let title = html_escape(vpath);
    let md_esc = html_escape(markdown_raw);
    let md2_css = if edit {
        format!("<link rel=\"stylesheet\" href=\"/.cpr/w/md2.css?_={ts}\">\n")
    } else {
        String::new()
    };
    let toolbar = if edit {
        "<a id=\"save\" href=\"?edit\" tt=\"Hotkey: ctrl-s\">save</a>\
         <a id=\"sbs\" href=\"#\" tt=\"editor and preview side by side\">sbs</a>\
         <a id=\"nsbs\" href=\"#\" tt=\"switch between editor and preview\">editor</a>\
         <div id=\"toolsbox\"><a id=\"tools\" href=\"#\">tools</a>\
         <a id=\"fmt_table\" href=\"#\">beautify table (ctrl-k)</a>\
         <a id=\"fmt_json\" href=\"#\">beautify json (ctrl-j)</a>\
         <a id=\"iter_uni\" href=\"#\">non-ascii: iterate (ctrl-u)</a>\
         <a id=\"mark_uni\" href=\"#\">non-ascii: markup</a>\
         <a id=\"cfg_uni\" href=\"#\">non-ascii: whitelist</a>\
         <a id=\"help\" href=\"#\">help</a></div><span id=\"lno\">L#</span>"
    } else if can_write {
        "<a href=\"?edit\">edit</a> <a href=\"?\">view raw</a>"
    } else {
        "<a href=\"?\">view raw</a>"
    };
    let md2_js = if edit {
        format!("<script nonce=\"{nonce}\" src=\"/.cpr/w/md2.js?_={ts}\"></script>\n")
    } else {
        String::new()
    };
    let cgv1 = json_hesc(&json!({"have_emp": 0, "md_no_br": 0, "nohtml": false, "modpoll_freq": 0}).to_string());
    format!(
        "<!DOCTYPE html><html lang=\"en\" id=\"ht_md\"><head><meta charset=\"utf-8\">\
         <title>{title}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.7\">\
         <link rel=\"stylesheet\" href=\"/.cpr/w/ui.css?_={ts}\">\
         <link rel=\"stylesheet\" href=\"/.cpr/w/md.css?_={ts}\">\n{md2_css}</head>\
         <body><div id=\"mn\"></div><div id=\"mh\">\
         <a id=\"lightswitch\" href=\"#\">go dark</a>\
         <a id=\"navtoggle\" href=\"#\">hide nav</a>\
         {toolbar}</div><div id=\"toc\"></div>\
         <div id=\"mtw\"><textarea id=\"mt\" autocomplete=\"off\">{md_esc}</textarea></div>\
         <div id=\"mw\"><div id=\"ml\"><div style=\"text-align:center;margin:5em 0\">Loading</div></div>\
         <div id=\"mp\" class=\"mdo\"></div></div><a href=\"#\" id=\"repl\">&pi;</a>\
         <script nonce=\"{nonce}\">\
         var SR=\"\",JS_NONCE=\"{nonce}\",CGV1={cgv1},last_modified={lastmod_ms},dfavico=\"\";\
         (function(){{var l=window.localStorage,drk=(l&&l.light)!=1,b=document.getElementById(\"lightswitch\"),\
         f=function(e){{if(e){{e.preventDefault();drk=!drk;}}document.documentElement.className=drk?\"z\":\"y\";\
         b.innerHTML=\"go \"+(drk?\"light\":\"dark\");try{{l.light=drk?0:1;}}catch(x){{}}}};b.onclick=f;f();}})();\
         </script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/util.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/deps/marked.js?_={ts}\"></script>\
         <script nonce=\"{nonce}\" src=\"/.cpr/w/md.js?_={ts}\"></script>\n{md2_js}</body></html>\n"
    )
}

pub fn render_msg_html(title: &str, h1: &str, h2_raw_html: &str, nonce: &str, redir: Option<&str>) -> String {
    let redir_js = redir
        .map(|u| {
            let safe = json_hesc(&json!(u).to_string());
            format!("<script nonce=\"{nonce}\">setTimeout(function(){{location.replace({safe});}},600);</script>")
        })
        .unwrap_or_default();
    format!(
        "<!DOCTYPE html><html lang=\"en\" id=\"ht_msg\"><head><meta charset=\"utf-8\">\
         <title>{}</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=0.8\">\
         <style>html,body,a{{margin:0;padding:0;border:none;color:#ccc;background:none;font-family:sans-serif}}\
         html{{background:#333}}#box{{padding:.5em 1em;background:#2c2c2c}}a{{color:#fc5}}</style>\
         </head><body><div id=\"box\"><h1>{}</h1><h2>{h2_raw_html}</h2></div>{redir_js}</body></html>\n",
        html_escape(title),
        html_escape(h1)
    )
}
