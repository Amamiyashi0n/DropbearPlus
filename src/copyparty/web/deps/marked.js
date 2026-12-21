/* Offline minimal Markdown parser exposing marked.parse(src, opts) for embedded copyparty UI. */
(function (root) {
	"use strict";

	function escHtml(s) {
		return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
	}

	function safeUrl(u) {
		var s = String(u || "").trim();
		if (/^(https?:|mailto:|ftp:|\/|#|\.\.?\/)/i.test(s) || s.indexOf(":") === -1) {
			return s.replace(/"/g, "&quot;");
		}
		return "#";
	}

	function slugify(s) {
		return String(s).toLowerCase().replace(/<[^>]*>/g, "").replace(/[^a-z0-9\u4e00-\u9fff]+/g, "-").replace(/^-+|-+$/g, "");
	}

	function inline(src, breaks) {
		var out = "";
		var s = String(src || "");
		var i = 0;
		while (i < s.length) {
			if (s.charAt(i) === "`") {
				var tickEnd = i;
				while (tickEnd < s.length && s.charAt(tickEnd) === "`") tickEnd++;
				var ticks = s.slice(i, tickEnd);
				var close = s.indexOf(ticks, tickEnd);
				if (close !== -1) {
					out += "<code>" + escHtml(s.slice(tickEnd, close)) + "</code>";
					i = close + ticks.length;
					continue;
				}
			}
			var sub = s.slice(i);
			var m;
			if ((m = sub.match(/^!\[([^\]]*)\]\(([^)\s]+)(?:\s+"([^"]*)")?\)/))) {
				out += '<img src="' + safeUrl(m[2]) + '" alt="' + escHtml(m[1]) + '"' + (m[3] ? ' title="' + escHtml(m[3]) + '"' : "") + " />";
				i += m[0].length;
				continue;
			}
			if ((m = sub.match(/^\[([^\]]+)\]\(([^)\s]+)(?:\s+"([^"]*)")?\)/))) {
				out += '<a href="' + safeUrl(m[2]) + '"' + (m[3] ? ' title="' + escHtml(m[3]) + '"' : "") + ">" + inline(m[1], breaks) + "</a>";
				i += m[0].length;
				continue;
			}
			if ((m = sub.match(/^<(https?:\/\/[^\s<>]+)>/i))) {
				var url = safeUrl(m[1]);
				out += '<a href="' + url + '">' + escHtml(m[1]) + "</a>";
				i += m[0].length;
				continue;
			}
			if ((m = sub.match(/^\*\*([^*]+)\*\*/)) || (m = sub.match(/^__([^_]+)__/))) {
				out += "<strong>" + inline(m[1], breaks) + "</strong>";
				i += m[0].length;
				continue;
			}
			if ((m = sub.match(/^~~([^~]+)~~/))) {
				out += "<del>" + inline(m[1], breaks) + "</del>";
				i += m[0].length;
				continue;
			}
			if ((m = sub.match(/^\*([^*\n]+)\*/)) || (m = sub.match(/^_([^_\n]+)_/))) {
				out += "<em>" + inline(m[1], breaks) + "</em>";
				i += m[0].length;
				continue;
			}
			if (s.charAt(i) === "\n") {
				out += breaks ? "<br />\n" : "\n";
				i++;
				continue;
			}
			var ch = s.charAt(i);
			if (ch === "&") out += "&amp;";
			else if (ch === "<") out += "&lt;";
			else if (ch === ">") out += "&gt;";
			else if (ch === '"') out += "&quot;";
			else out += ch;
			i++;
		}
		return out;
	}

	function splitTableRow(line) {
		var t = line.trim();
		if (t.charAt(0) === "|") t = t.slice(1);
		if (t.charAt(t.length - 1) === "|") t = t.slice(0, -1);
		return t.split("|").map(function (c) { return c.trim(); });
	}

	function isTableSep(line) {
		var cells = splitTableRow(line);
		if (!cells.length) return false;
		for (var k = 0; k < cells.length; k++) {
			if (!/^:?-{1,}:?$/.test(cells[k])) return false;
		}
		return true;
	}

	function parseAlign(cell) {
		var l = cell.charAt(0) === ":";
		var r = cell.charAt(cell.length - 1) === ":";
		if (l && r) return ' style="text-align:center"';
		if (r) return ' style="text-align:right"';
		if (l) return ' style="text-align:left"';
		return "";
	}

	function parse(src, opts) {
		opts = opts || {};
		var breaks = !!opts.breaks;
		var lines = String(src || "").replace(/\r\n?/g, "\n").split("\n");
		var out = [];
		var i = 0;

		while (i < lines.length) {
			var line = lines[i];

			if (/^\s*$/.test(line)) {
				i++;
				continue;
			}

			var fence = line.match(/^\s*(```+|~~~+)\s*([a-zA-Z0-9_+-]*)\s*$/);
			if (fence) {
				var mark = fence[1];
				var lang = fence[2];
				var buf = [];
				i++;
				while (i < lines.length && lines[i].trim().indexOf(mark) !== 0) {
					buf.push(lines[i]);
					i++;
				}
				i++;
				var cls = lang ? ' class="language-' + escHtml(lang) + '"' : "";
				out.push("<pre><code" + cls + ">" + escHtml(buf.join("\n")) + "</code></pre>");
				continue;
			}

			var h = line.match(/^(#{1,6})\s+(.*)$/);
			if (h) {
				var lv = h[1].length;
				var body = h[2].replace(/\s+#+\s*$/, "");
				var id = slugify(body);
				out.push("<h" + lv + (id ? ' id="' + id + '"' : "") + ">" + inline(body, breaks) + "</h" + lv + ">");
				i++;
				continue;
			}

			if (/^\s*([-*_])(?:\s*\1){2,}\s*$/.test(line)) {
				out.push("<hr />");
				i++;
				continue;
			}

			if (i + 1 < lines.length && line.indexOf("|") !== -1 && isTableSep(lines[i + 1])) {
				var head = splitTableRow(line);
				var aligns = splitTableRow(lines[i + 1]).map(parseAlign);
				var t = "<table><thead><tr>";
				for (var c = 0; c < head.length; c++) {
					t += "<th" + (aligns[c] || "") + ">" + inline(head[c], breaks) + "</th>";
				}
				t += "</tr></thead><tbody>";
				i += 2;
				while (i < lines.length && lines[i].indexOf("|") !== -1 && !/^\s*$/.test(lines[i])) {
					var row = splitTableRow(lines[i]);
					t += "<tr>";
					for (var r = 0; r < head.length; r++) {
						t += "<td" + (aligns[r] || "") + ">" + inline(row[r] || "", breaks) + "</td>";
					}
					t += "</tr>";
					i++;
				}
				t += "</tbody></table>";
				out.push(t);
				continue;
			}

			if (/^\s*>\s?/.test(line)) {
				var q = [];
				while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
					q.push(lines[i].replace(/^\s*>\s?/, ""));
					i++;
				}
				out.push("<blockquote>" + parse(q.join("\n"), opts) + "</blockquote>");
				continue;
			}

			if (/^\s*[-*+]\s+/.test(line)) {
				var ul = [];
				while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
					var item = lines[i].replace(/^\s*[-*+]\s+/, "");
					var chk = item.match(/^\[([ xX])\]\s+(.*)$/);
					if (chk) {
						item = '<input type="checkbox" disabled' + (chk[1] !== " " ? " checked" : "") + " /> " + inline(chk[2], breaks);
					} else {
						item = inline(item, breaks);
					}
					ul.push("<li>" + item + "</li>");
					i++;
				}
				out.push("<ul>" + ul.join("") + "</ul>");
				continue;
			}

			if (/^\s*\d+[.)]\s+/.test(line)) {
				var ol = [];
				while (i < lines.length && /^\s*\d+[.)]\s+/.test(lines[i])) {
					ol.push("<li>" + inline(lines[i].replace(/^\s*\d+[.)]\s+/, ""), breaks) + "</li>");
					i++;
				}
				out.push("<ol>" + ol.join("") + "</ol>");
				continue;
			}

			if (/^(?: {4}|\t)/.test(line)) {
				var ind = [];
				while (i < lines.length && (/^(?: {4}|\t)/.test(lines[i]) || /^\s*$/.test(lines[i]))) {
					ind.push(lines[i].replace(/^(?: {4}|\t)/, ""));
					i++;
				}
				while (ind.length && ind[ind.length - 1] === "") ind.pop();
				out.push("<pre><code>" + escHtml(ind.join("\n")) + "</code></pre>");
				continue;
			}

			var p = [line];
			i++;
			while (
				i < lines.length &&
				!/^\s*$/.test(lines[i]) &&
				!/^\s*(```|~~~|#{1,6}\s|>\s?|[-*+]\s|\d+[.)]\s)/.test(lines[i]) &&
				!(i + 1 < lines.length && lines[i].indexOf("|") !== -1 && isTableSep(lines[i + 1]))
			) {
				p.push(lines[i]);
				i++;
			}
			out.push("<p>" + inline(p.join("\n"), breaks) + "</p>");
		}
		return out.join("\n");
	}

	var marked = {
		parse: parse,
		setOptions: function () { return marked; },
		use: function () { return marked; },
		defaults: {}
	};
	root.marked = marked;
	if (!root.DOMPurify) {
		root.DOMPurify = {
			sanitize: function (html) {
				return String(html || "")
					.replace(/<(script|style|iframe|object|embed)\b[\s\S]*?<\/\1>/gi, "")
					.replace(/\s+on[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "")
					.replace(/(href|src)\s*=\s*(["'])\s*javascript:[^"']*\2/gi, '$1="#"');
			}
		};
	}
})(typeof window !== "undefined" ? window : this);
