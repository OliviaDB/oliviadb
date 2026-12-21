// SPDX-License-Identifier: Apache-2.0
// A notice at the top of every page of an older (or development) version of the documentation,
// with a link to the same page in the latest version. The versions come from mike's
// versions.json at the site root; the latest one is the version with the alias "latest".
(function () {
  function run() {
  var old = document.getElementById("olv-version-banner");
  if (old) old.remove();
  var parts = location.pathname.split("/").filter(Boolean);
  if (!parts.length || parts[0] === "latest") return;
  var here = parts[0];
  fetch("/versions.json").then(function (r) { return r.ok ? r.json() : null; }).then(function (vs) {
    if (!vs) return;
    var latest = null, known = false;
    vs.forEach(function (v) {
      if (v.version === here) known = true;
      if ((v.aliases || []).indexOf("latest") >= 0) latest = v.version;
    });
    if (!known || !latest || here === latest) return;
    var rest = parts.slice(1).join("/");
    var target = "/latest/" + (rest ? rest + (location.pathname.endsWith("/") ? "/" : "") : "");
    var show = function (href) {
      if (document.getElementById("olv-version-banner")) return;
      var d = document.createElement("div");
      d.id = "olv-version-banner";
      d.setAttribute("role", "note");
      d.style.cssText = "background:#C9A43B;color:#16352B;font:600 15px/1.4 'Schibsted Grotesk',system-ui,sans-serif;padding:10px 16px;text-align:center;position:relative;z-index:10";
      var dev = here === "dev";
      d.appendChild(document.createTextNode(dev
        ? "You are reading the documentation of the development version. "
        : "You are reading the documentation of OliviaDB " + here + ". A newer version, " + latest + ", is available: "));
      var a = document.createElement("a");
      a.href = href + location.hash;
      a.style.cssText = "color:#16352B;text-decoration:underline";
      a.textContent = dev ? "read the latest release " + latest : "read this page in the latest version";
      d.appendChild(a);
      document.body.insertBefore(d, document.body.firstChild);
    };
    fetch(target, { method: "HEAD" }).then(function (r) { show(r.ok ? target : "/latest/"); }, function () { show("/latest/"); });
  }, function () {});
  }
  // Material's instant navigation changes the page without reloading: run again on each change.
  if (window.document$ && window.document$.subscribe) window.document$.subscribe(run); else run();
})();
