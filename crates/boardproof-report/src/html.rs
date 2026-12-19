//! Standalone zero-CDN offline HTML/SVG visual report renderer.
//!
//! Produces a single self-contained `.html` file with:
//! - Interactive 2D SVG PCB viewport (pan, wheel zoom, fit, layer toggles, live coordinates)
//! - Diagnostic overlay geometry (`PointMarker`, `Polyline`, `Polygon`) synchronized with sidebar
//! - Engine, severity, net, and RefDes filtering
//! - Rule pass/fail matrix, Waived Findings Audit Drawer, and engineering disclaimer
//! - Zero external CDN links, fonts, or scripts (`Content-Security-Policy: default-src 'none'`)
//! - Byte-for-bit deterministic output (zero timestamps, zero random IDs)

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use boardproof_ir::{DesignGraph, SpatialIndex};
use boardproof_rules::{
    Diagnostic, MetricValue, RuleCatalogEntry, RuleDescriptor, Severity, WaiverSource,
};

use crate::svg::{
    DiagFocus, SvgBoard, format_f64_mm, render_board_svg, render_board_svg_with_index,
};
use crate::{BoardStats, ReportV1, RunStatus, display_name_for_tool, filterable_engines};

/// Embedded vanilla JavaScript driving pan/zoom, layer toggles, sidebar
/// filtering, and finding-to-SVG selection. Kept strictly under 15 KB unminified.
pub const VIEWER_JS: &str = r#"(function(){
"use strict";
var dataEl=document.getElementById("bp-data");
var svg=document.getElementById("bp-svg");
var vp=document.getElementById("bp-viewport");
var coordsEl=document.getElementById("bp-coords");
var countEl=document.getElementById("bp-visible-count");
var searchEl=document.getElementById("bp-search");
if(!dataEl||!svg||!vp)return;
var data=JSON.parse(dataEl.textContent||"{}");
var initVB=data.viewBox||[0,0,100,60];
var focus=data.focus||[];
var vb=initVB.slice();
var animId=0;
var selected=-1;
var activeEngine="all";
var activeSev="all";

function clampVB(b){
  var minW=Math.max(initVB[2]/80,0.5);
  var maxW=initVB[2]*4;
  var w=Math.min(maxW,Math.max(minW,b[2]));
  var aspect=initVB[3]/Math.max(initVB[2],1e-6);
  var h=w*aspect;
  var cx=b[0]+b[2]/2;
  var cy=b[1]+b[3]/2;
  return [cx-w/2,cy-h/2,w,h];
}

function applyVB(b){
  vb=clampVB(b);
  svg.setAttribute("viewBox",vb.map(function(n){return n.toFixed(3);}).join(" "));
  var s=Math.min(1.15,Math.max(0.10,vb[2]/Math.max(initVB[2],1e-6)));
  svg.style.setProperty("--bp-pin-scale",s.toFixed(4));
}

function animateVB(target){
  if(animId)cancelAnimationFrame(animId);
  var from=vb.slice();
  var to=clampVB(target);
  var start=performance.now();
  var dur=220;
  function step(now){
    var t=Math.min(1,(now-start)/dur);
    var e=1-Math.pow(1-t,3);
    applyVB([
      from[0]+(to[0]-from[0])*e,
      from[1]+(to[1]-from[1])*e,
      from[2]+(to[2]-from[2])*e,
      from[3]+(to[3]-from[3])*e
    ]);
    if(t<1)animId=requestAnimationFrame(step);
    else animId=0;
  }
  animId=requestAnimationFrame(step);
}

function clientToBoard(cx,cy){
  var rect=svg.getBoundingClientRect();
  if(!rect.width||!rect.height)return [vb[0],vb[1]];
  var scale=Math.min(rect.width/vb[2],rect.height/vb[3]);
  var drawW=vb[2]*scale;
  var drawH=vb[3]*scale;
  var offX=(rect.width-drawW)/2;
  var offY=(rect.height-drawH)/2;
  var bx=vb[0]+(cx-rect.left-offX)/scale;
  var by=vb[1]+(cy-rect.top-offY)/scale;
  return [bx,by];
}

function zoomAt(factor,cx,cy){
  if(animId){cancelAnimationFrame(animId);animId=0;}
  var pt=clientToBoard(cx,cy);
  var nw=vb[2]*factor;
  var nh=vb[3]*factor;
  var rx=(pt[0]-vb[0])/vb[2];
  var ry=(pt[1]-vb[1])/vb[3];
  applyVB([pt[0]-rx*nw,pt[1]-ry*nh,nw,nh]);
}

vp.addEventListener("wheel",function(ev){
  ev.preventDefault();
  var factor=ev.deltaY<0?0.82:1.22;
  zoomAt(factor,ev.clientX,ev.clientY);
},{passive:false});

var dragging=false,dragStart=null,vbStart=null;
vp.addEventListener("pointerdown",function(ev){
  if(ev.button!==0)return;
  if(ev.target.closest&&ev.target.closest(".overlay-item"))return;
  if(animId){cancelAnimationFrame(animId);animId=0;}
  dragging=true;
  dragStart=[ev.clientX,ev.clientY];
  vbStart=vb.slice();
  vp.classList.add("dragging");
  if(vp.setPointerCapture)vp.setPointerCapture(ev.pointerId);
});

vp.addEventListener("pointermove",function(ev){
  if(coordsEl){
    var pt=clientToBoard(ev.clientX,ev.clientY);
    coordsEl.textContent="X "+pt[0].toFixed(2)+" mm, Y "+pt[1].toFixed(2)+" mm";
  }
  if(!dragging||!dragStart||!vbStart)return;
  var rect=svg.getBoundingClientRect();
  var scale=Math.min(rect.width/vbStart[2],rect.height/vbStart[3]);
  if(scale<=0)return;
  var dx=(ev.clientX-dragStart[0])/scale;
  var dy=(ev.clientY-dragStart[1])/scale;
  applyVB([vbStart[0]-dx,vbStart[1]-dy,vbStart[2],vbStart[3]]);
});

function stopDrag(ev){
  if(!dragging)return;
  dragging=false;
  vp.classList.remove("dragging");
  if(ev&&vp.releasePointerCapture){
    try{vp.releasePointerCapture(ev.pointerId);}catch(_){}
  }
}
vp.addEventListener("pointerup",stopDrag);
vp.addEventListener("pointercancel",stopDrag);

var btnIn=document.getElementById("bp-zoom-in");
var btnOut=document.getElementById("bp-zoom-out");
var btnFit=document.getElementById("bp-zoom-fit");
if(btnIn)btnIn.addEventListener("click",function(){
  var r=svg.getBoundingClientRect();
  zoomAt(0.75,r.left+r.width/2,r.top+r.height/2);
});
if(btnOut)btnOut.addEventListener("click",function(){
  var r=svg.getBoundingClientRect();
  zoomAt(1.33,r.left+r.width/2,r.top+r.height/2);
});
if(btnFit)btnFit.addEventListener("click",function(){animateVB(initVB);});

document.querySelectorAll("[data-layer-toggle]").forEach(function(btn){
  btn.addEventListener("click",function(){
    var id=btn.getAttribute("data-layer-toggle");
    var grp=document.getElementById(id);
    if(!grp)return;
    var on=btn.getAttribute("aria-pressed")==="true";
    btn.setAttribute("aria-pressed",on?"false":"true");
    btn.classList.toggle("active",!on);
    grp.style.display=on?"none":"";
  });
});

var cards=Array.prototype.slice.call(document.querySelectorAll(".diag-card"));
var overlays={};
document.querySelectorAll(".overlay-item").forEach(function(g){
  var idx=parseInt(g.getAttribute("data-diag-idx"),10);
  if(!isNaN(idx))overlays[idx]=g;
});

function selectDiag(idx,scrollCard,panSvg){
  if(selected>=0){
    var prevCard=cards[selected];
    if(prevCard)prevCard.classList.remove("selected");
    var prevOv=overlays[selected];
    if(prevOv)prevOv.classList.remove("active");
  }
  selected=idx;
  if(idx<0)return;
  var card=cards[idx];
  if(card){
    card.classList.add("selected");
    if(scrollCard&&card.scrollIntoView){
      card.scrollIntoView({block:"nearest",behavior:"smooth"});
    }
  }
  var ov=overlays[idx];
  if(ov){
    ov.classList.add("active");
    if(ov.parentNode)ov.parentNode.appendChild(ov);
  }
  if(panSvg&&focus[idx]&&focus[idx].ok){
    var f=focus[idx];
    var aspect=initVB[3]/Math.max(initVB[2],1e-6);
    var w=f.s;
    var h=w*aspect;
    animateVB([f.x-w/2,f.y-h/2,w,h]);
  }
}

cards.forEach(function(card,idx){
  card.addEventListener("click",function(ev){
    if(ev.target.closest&&ev.target.closest(".copy-waiver"))return;
    selectDiag(idx,false,true);
  });
});

function switchTab(name){
  document.querySelectorAll("[data-tab]").forEach(function(b){
    var on=b.getAttribute("data-tab")===name;
    b.classList.toggle("active",on);
    b.setAttribute("aria-selected",on?"true":"false");
  });
  document.querySelectorAll("[data-tab-panel]").forEach(function(p){
    p.classList.toggle("active",p.getAttribute("data-tab-panel")===name);
  });
}

document.querySelectorAll("[data-tab]").forEach(function(btn){
  btn.addEventListener("click",function(){
    switchTab(btn.getAttribute("data-tab")||"findings");
  });
});

Object.keys(overlays).forEach(function(k){
  var idx=parseInt(k,10);
  overlays[idx].addEventListener("click",function(ev){
    ev.stopPropagation();
    switchTab("findings");
    selectDiag(idx,true,false);
  });
});

document.querySelectorAll(".jump-diag").forEach(function(btn){
  btn.addEventListener("click",function(){
    var idx=parseInt(btn.getAttribute("data-diag-idx"),10);
    var card=cards[idx];
    if(card){
      switchTab("findings");
      if(activeEngine!=="all"&&activeEngine!==card.dataset.engine)activeEngine="all";
      if(activeSev!=="all"&&activeSev!=="waived")activeSev="waived";
      if(searchEl&&card.dataset.search.indexOf(searchEl.value.trim().toLowerCase())===-1)searchEl.value="";
      applyFilters();
      var toggle=document.querySelector('[data-layer-toggle="layer-overlays"]');
      if(toggle&&toggle.getAttribute("aria-pressed")==="false")toggle.click();
      selectDiag(idx,true,true);
    }
  });
});

document.querySelectorAll(".copy-waiver").forEach(function(btn){
  btn.addEventListener("click",function(ev){
    ev.stopPropagation();
    var text=btn.getAttribute("data-waiver")||"";
    if(navigator.clipboard&&navigator.clipboard.writeText){
      navigator.clipboard.writeText(text).then(function(){
        var old=btn.textContent;
        btn.textContent="Copied";
        setTimeout(function(){btn.textContent=old;},1200);
      });
    }
  });
});

function applyFilters(){
  document.querySelectorAll("[data-filter-engine]").forEach(function(b){
    b.classList.toggle("active",b.dataset.filterEngine===activeEngine);
  });
  document.querySelectorAll("[data-filter-sev]").forEach(function(b){
    b.classList.toggle("active",b.dataset.filterSev===activeSev);
  });
  var q=(searchEl?searchEl.value:"").trim().toLowerCase();
  var shown=0;
  for(var i=0;i<cards.length;i++){
    var c=cards[i];
    var eng=c.getAttribute("data-engine")||"";
    var sev=c.getAttribute("data-severity")||"";
    var waived=c.getAttribute("data-waived")==="true";
    var hay=c.getAttribute("data-search")||"";
    var matchEng=activeEngine==="all"||eng===activeEngine;
    var matchSev=activeSev==="all"
      ||(activeSev==="waived"?waived:(!waived&&sev===activeSev));
    var matchQ=!q||hay.indexOf(q)!==-1;
    var vis=matchEng&&matchSev&&matchQ;
    c.style.display=vis?"":"none";
    if(overlays[i])overlays[i].style.display=vis?"":"none";
    if(vis)shown++;
  }
  if(countEl)countEl.textContent="Showing "+shown+" of "+cards.length;
}

document.querySelectorAll("[data-filter-engine]").forEach(function(btn){
  btn.addEventListener("click",function(){
    activeEngine=btn.getAttribute("data-filter-engine")||"all";
    applyFilters();
  });
});

document.querySelectorAll("[data-filter-sev]").forEach(function(btn){
  btn.addEventListener("click",function(){
    activeSev=btn.getAttribute("data-filter-sev")||"all";
    applyFilters();
  });
});

if(searchEl)searchEl.addEventListener("input",applyFilters);

document.addEventListener("keydown",function(ev){
  if(document.activeElement===searchEl)return;
  if(ev.key==="0"){animateVB(initVB);}
  else if(ev.key==="+"||ev.key==="="){
    var r=svg.getBoundingClientRect();
    zoomAt(0.75,r.left+r.width/2,r.top+r.height/2);
  }else if(ev.key==="-"){
    var r2=svg.getBoundingClientRect();
    zoomAt(1.33,r2.left+r2.width/2,r2.top+r2.height/2);
  }else if(ev.key==="Escape"){
    selectDiag(-1,false,false);
  }
});

applyVB(initVB);
applyFilters();
})();"#;

/// Options customizing the rendered offline HTML/SVG visual report.
#[derive(Debug, Clone, Default)]
pub struct HtmlReportOptions {
    /// Parsed board entity counts displayed in the header bar.
    pub stats: Option<BoardStats>,
    /// Copper weight summary label (e.g., `"1oz"`, `"2oz"`).
    pub copper_oz: Option<String>,
    /// Enabled rule descriptors for this run (used for rule pass/fail matrix disabled vs skipped state).
    pub executed_rules: Vec<RuleDescriptor>,
    /// Optional rule catalog driving the rule pass/fail matrix and tooltips (defaults to core catalog when empty).
    pub catalog: Vec<RuleCatalogEntry>,
    /// Optional ordered filterable engine IDs for sidebar filter buttons (defaults to registered engines in report).
    pub filter_engines: Vec<String>,
    /// Optional display brand override (defaults to [`display_name_for_tool`]).
    pub display_name: Option<String>,
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Escape JSON for safe embedding inside a `<script type="application/json">` tag
/// so `</script>` and JS line separators can never break out.
fn escape_json_for_script(raw_json: &str) -> String {
    raw_json
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn finding_detail(d: &Diagnostic) -> String {
    let mut text = format!("<strong>{}</strong>", escape_html(&d.title));
    if !d.message.is_empty() {
        text.push(' ');
        text.push_str(&escape_html(&d.message));
    }
    text
}

fn format_metric(val: &MetricValue) -> String {
    match val {
        MetricValue::Null => "null".to_owned(),
        MetricValue::Int(i) => i.to_string(),
        MetricValue::Float(f) => {
            if !f.is_finite() {
                "0".to_owned()
            } else {
                format_f64_mm(*f)
            }
        }
        MetricValue::Bool(b) => b.to_string(),
        MetricValue::Text(s) => s.clone(),
    }
}

fn waiver_snippet(diag: &Diagnostic) -> String {
    let mut out = String::new();
    out.push_str("[[waivers]]\n");
    let _ = writeln!(out, "rule = {:?}", diag.rule_id);
    let _ = writeln!(out, "fingerprint = {:?}", diag.fingerprint);
    if !diag.refs.is_empty() {
        let _ = writeln!(out, "refs = {:?}", diag.refs);
    }
    if !diag.nets.is_empty() {
        let _ = writeln!(out, "nets = {:?}", diag.nets);
    }
    out.push_str("reason = \"Reviewed and accepted for this revision.\"");
    out
}

fn build_viewer_data_json(view_box: [f64; 4], focus: &[DiagFocus]) -> String {
    let mut out = String::with_capacity(256 + focus.len() * 48);
    let _ = write!(
        out,
        "{{\"viewBox\":[{},{},{},{}],\"focus\":[",
        format_f64_mm(view_box[0]),
        format_f64_mm(view_box[1]),
        format_f64_mm(view_box[2]),
        format_f64_mm(view_box[3]),
    );
    for (i, f) in focus.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if f.has_location {
            let _ = write!(
                out,
                "{{\"ok\":true,\"x\":{},\"y\":{},\"s\":{}}}",
                format_f64_mm(f.cx_mm),
                format_f64_mm(f.cy_mm),
                format_f64_mm(f.span_mm),
            );
        } else {
            out.push_str("{\"ok\":false}");
        }
    }
    out.push_str("]}");
    escape_json_for_script(&out)
}

fn render_rule_matrix(
    report: &ReportV1,
    executed: &[RuleDescriptor],
    catalog: &[RuleCatalogEntry],
) -> (String, usize) {
    let executed_ids: BTreeSet<&str> = executed.iter().map(|r| r.id).collect();
    let mut active_counts: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for d in &report.diagnostics {
        let entry = active_counts.entry(d.rule_id.as_str()).or_default();
        match d.severity {
            Severity::Error => entry.0 += 1,
            Severity::Warning => entry.1 += 1,
            Severity::Info => entry.2 += 1,
        }
    }
    let mut waived_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for d in &report.waived_diagnostics {
        *waived_counts.entry(d.rule_id.as_str()).or_default() += 1;
    }

    let analysis_rules: Vec<&RuleCatalogEntry> =
        catalog.iter().filter(|rule| !rule.is_meta()).collect();
    let core_analysis_count = boardproof_rules::all_rule_catalog()
        .iter()
        .filter(|rule| !rule.is_meta())
        .count();
    let is_core_only = analysis_rules.len() == core_analysis_count
        && analysis_rules
            .iter()
            .all(|r| boardproof_rules::find_rule_catalog(r.id).is_some());

    let mut rows = String::new();
    for rule in &analysis_rules {
        let (badge_cls, status_text) =
            if let Some(&(errs, warns, infos)) = active_counts.get(rule.id) {
                if errs > 0 {
                    ("error", format!("{errs} err"))
                } else if warns > 0 {
                    ("warning", format!("{warns} warn"))
                } else {
                    ("info", format!("{infos} info"))
                }
            } else if let Some(&w) = waived_counts.get(rule.id) {
                ("waived", format!("{w} waived"))
            } else if !executed_ids.contains(rule.id) {
                ("skipped", "Disabled".to_owned())
            } else if let Some(reason) = report.project.skipped_rules.get(rule.id) {
                ("skipped", format!("Skipped ({})", escape_html(reason)))
            } else if rule.engine == "rp" && report.project.return_path_skip_reason.is_some() {
                ("skipped", "Skipped (&gt;2L)".to_owned())
            } else {
                ("pass", "Pass".to_owned())
            };

        let _ = writeln!(
            rows,
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td><span class=\"pill {badge_cls}\">{status_text}</span></td></tr>",
            escape_html(rule.id),
            escape_html(rule.engine),
            escape_html(rule.summary),
        );
    }

    let heading = if is_core_only {
        format!(
            "Rule Pass/Fail Matrix ({} Core Rules)",
            analysis_rules.len()
        )
    } else {
        format!("Rule Pass/Fail Matrix ({} Rules)", analysis_rules.len())
    };
    let html = format!(
        "<div class=\"panel-scroll\">\n\
<h2 class=\"panel-title\">{heading}</h2>\n\
<table class=\"audit-table\"><thead><tr><th>Rule</th><th>Engine</th><th>Title</th><th>Status</th></tr></thead><tbody>\n\
{rows}</tbody></table>\n\
</div>\n"
    );
    (html, analysis_rules.len())
}

fn render_waived_drawer(report: &ReportV1) -> String {
    let count = report.waived_diagnostics.len();
    let mut rows = String::new();
    if count == 0 {
        rows.push_str(
            "<tr><td colspan=\"6\" class=\"muted\">No waived findings in this run.</td></tr>\n",
        );
    } else {
        let base_idx = report.diagnostics.len();
        for (offset, diag) in report.waived_diagnostics.iter().enumerate() {
            let idx = base_idx + offset;
            if let Some(w) = &diag.waiver {
                let source = match w.source {
                    WaiverSource::ConfigFile => "boardproof.toml",
                    WaiverSource::InlineProperty => "BoardProof_Ignore",
                };
                let jump = if diag.location.x_mm.is_some() && diag.location.y_mm.is_some() {
                    format!(
                        " <button type=\"button\" class=\"jump-diag\" data-diag-idx=\"{idx}\">Locate</button>"
                    )
                } else {
                    String::new()
                };
                let _ = writeln!(
                    rows,
                    "<tr><td><code>{}</code>{jump}</td><td>{}</td><td>{}</td><td>{}</td><td>{} ({source})</td><td>{}</td></tr>",
                    escape_html(&diag.rule_id),
                    escape_html(&diag.location.scope),
                    finding_detail(diag),
                    escape_html(&w.reason),
                    escape_html(w.author.as_deref().unwrap_or("—")),
                    escape_html(w.expires.as_deref().unwrap_or("—")),
                );
            }
        }
    }

    format!(
        "<div class=\"panel-scroll\">\n\
<h2 class=\"panel-title\">Waived Findings Audit Drawer ({count})</h2>\n\
<table class=\"audit-table\"><thead><tr><th>Rule</th><th>Scope</th><th>Detail</th><th>Reason</th><th>Author / Source</th><th>Expires</th></tr></thead><tbody>\n\
{rows}</tbody></table>\n\
</div>\n"
    )
}

fn render_diagnostic_cards(report: &ReportV1) -> String {
    let all_diags: Vec<(&Diagnostic, bool)> = report
        .diagnostics
        .iter()
        .map(|d| (d, false))
        .chain(report.waived_diagnostics.iter().map(|d| (d, true)))
        .collect();

    if all_diags.is_empty() {
        return "<div class=\"empty-state\">No active or waived findings. All enabled checks passed.</div>\n"
            .to_owned();
    }

    let mut out = String::with_capacity(all_diags.len() * 384);
    for (idx, (diag, waived)) in all_diags.iter().enumerate() {
        let sev = match diag.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        let pill_cls = if *waived { "waived" } else { sev };
        let pill_label = if *waived { "waived" } else { sev };

        let loc_line = match diag.location.line {
            Some(line) => format!("{}:{line}", diag.location.file),
            None => diag.location.file.clone(),
        };
        let xy_text = match (diag.location.x_mm, diag.location.y_mm) {
            (Some(x), Some(y)) => format!(" @ {}, {} mm", format_f64_mm(x), format_f64_mm(y)),
            _ => String::new(),
        };

        let mut search_parts = vec![
            diag.rule_id.to_ascii_lowercase(),
            diag.engine.to_ascii_lowercase(),
            diag.subtype.to_ascii_lowercase(),
            diag.title.to_ascii_lowercase(),
            diag.message.to_ascii_lowercase(),
            diag.location.file.to_ascii_lowercase(),
            diag.location.scope.to_ascii_lowercase(),
        ];
        for r in &diag.refs {
            search_parts.push(r.to_ascii_lowercase());
        }
        for n in &diag.nets {
            search_parts.push(n.to_ascii_lowercase());
        }
        let search_blob = escape_html(&search_parts.join(" "));

        let tooltip = boardproof_rules::find_rule_catalog(&diag.rule_id)
            .filter(|entry| entry.engine == "thm")
            .map(|entry| format!(" title=\"{}\"", escape_html(entry.thresholds_and_equations)))
            .unwrap_or_default();

        let mut meta_chips = String::new();
        if !diag.refs.is_empty() {
            let _ = write!(
                meta_chips,
                "<span class=\"chip\">Refs: {}</span>",
                escape_html(&diag.refs.join(", "))
            );
        }
        if !diag.nets.is_empty() {
            let _ = write!(
                meta_chips,
                "<span class=\"chip\">Nets: {}</span>",
                escape_html(&diag.nets.join(", "))
            );
        }

        let mut metrics_html = String::new();
        if !diag.metrics.is_empty() {
            metrics_html.push_str("<dl class=\"metrics\">");
            for (k, v) in &diag.metrics {
                let _ = write!(
                    metrics_html,
                    "<dt>{}</dt><dd>{}</dd>",
                    escape_html(k),
                    escape_html(&format_metric(v))
                );
            }
            metrics_html.push_str("</dl>");
        }

        let waiver_note = if let Some(w) = &diag.waiver {
            format!(
                "<p class=\"waiver-note\"><strong>Waived:</strong> {}</p>",
                escape_html(&w.reason)
            )
        } else {
            format!(
                "<button type=\"button\" class=\"copy-waiver\" data-waiver=\"{}\">Copy Waiver TOML</button>",
                escape_html(&waiver_snippet(diag))
            )
        };

        let subtype_chip = if diag.subtype.is_empty() {
            String::new()
        } else {
            format!(
                "<span class=\"subtype-badge\">{}</span>",
                escape_html(&diag.subtype.replace('_', " "))
            )
        };
        let card_body = if diag.message.is_empty() {
            format!("<strong>{}</strong>", escape_html(&diag.title))
        } else {
            format!(
                "<strong>{}</strong><div class=\"card-subtitle\">{}</div>",
                escape_html(&diag.message),
                escape_html(&diag.title),
            )
        };

        let _ = writeln!(
            out,
            "<article class=\"diag-card\" data-diag-idx=\"{idx}\" data-engine=\"{}\" data-severity=\"{sev}\" data-waived=\"{}\" data-search=\"{search_blob}\">\n\
  <div class=\"card-head\"><span class=\"idx-num\">#{}</span><span class=\"pill {pill_cls}\">{pill_label}</span><code class=\"rule-code\"{tooltip}>{}</code>{subtype_chip}<span class=\"scope\">{}</span></div>\n\
  <div class=\"card-title\">{card_body}</div>\n\
  <div class=\"card-loc\"><code>{}</code>{xy_text}</div>\n\
  <div class=\"card-chips\">{meta_chips}</div>\n\
  <div class=\"card-detail\">\n\
    <p class=\"card-fix\"><strong>Fix:</strong> {}</p>\n\
    {metrics_html}\n\
    <div class=\"card-foot\"><span class=\"fp\">Fingerprint: <code>{}</code></span>{waiver_note}</div>\n\
  </div>\n\
</article>",
            escape_html(&diag.engine),
            if *waived { "true" } else { "false" },
            idx + 1,
            escape_html(&diag.rule_id),
            escape_html(&diag.location.scope),
            escape_html(&loc_line),
            escape_html(&diag.remediation),
            escape_html(&diag.fingerprint),
        );
    }
    out
}

/// Render the full standalone, air-gapped offline interactive HTML/SVG board
/// viewer for `--html-out`.
#[must_use]
pub fn render_html(report: &ReportV1, graph: &DesignGraph, options: &HtmlReportOptions) -> String {
    render_viewer(report, render_board_svg(report, graph), options)
}

/// Render using the connectivity already resolved during board verification.
#[must_use]
pub fn render_html_with_index(
    report: &ReportV1,
    graph: &DesignGraph,
    spatial: &SpatialIndex,
    options: &HtmlReportOptions,
) -> String {
    render_viewer(
        report,
        render_board_svg_with_index(report, graph, Some(spatial)),
        options,
    )
}

fn render_viewer(report: &ReportV1, board: SvgBoard, options: &HtmlReportOptions) -> String {
    let status_label = match report.summary.status {
        RunStatus::Pass => "PASS",
        RunStatus::Fail => "FAIL",
    };
    let status_class = match report.summary.status {
        RunStatus::Pass => "pass",
        RunStatus::Fail => "fail",
    };

    let data_json = build_viewer_data_json(board.view_box, &board.diag_focus);

    let mut layer_buttons = String::new();
    for layer in &board.layers {
        let active = if layer.default_visible { " active" } else { "" };
        let pressed = if layer.default_visible {
            "true"
        } else {
            "false"
        };
        let _ = writeln!(
            layer_buttons,
            "<button type=\"button\" class=\"layer-btn{active}\" data-layer-toggle=\"{}\" aria-pressed=\"{pressed}\"><span class=\"swatch\" style=\"background:{}\"></span>{}</button>",
            escape_html(&layer.id),
            escape_html(&layer.color),
            escape_html(&layer.label),
        );
    }

    let mut notices = String::new();
    if !report.project.stale_zones.is_empty() {
        let _ = writeln!(
            notices,
            "<span class=\"notice warn\">Stale zones: {}</span>",
            escape_html(&report.project.stale_zones.join(", "))
        );
    }
    if !report.project.unfilled_zones.is_empty() {
        let _ = writeln!(
            notices,
            "<span class=\"notice warn\">Unfilled zones: {}</span>",
            escape_html(&report.project.unfilled_zones.join(", "))
        );
    }
    if let Some(reason) = &report.project.return_path_skip_reason {
        let _ = writeln!(
            notices,
            "<span class=\"notice info\">{}</span>",
            escape_html(reason)
        );
    }

    let stats_line = options.stats.map_or_else(String::new, |s| {
        format!(
            "<span>{} footprints · {} tracks · {} vias · {} zones</span>",
            s.footprints, s.tracks, s.vias, s.zones
        )
    });
    let copper_label = options
        .copper_oz
        .as_deref()
        .map(|oz| {
            if report.project.stackup_inferred {
                format!("{oz} (inferred)")
            } else {
                oz.to_owned()
            }
        })
        .unwrap_or_else(|| "—".to_owned());
    let fabs = report.project.fabrication_summary();

    let viewport_banner = if board.has_pcb {
        String::new()
    } else {
        "<div class=\"sch-only-banner\">Schematic-only verification run (no PCB geometry present). Inspect findings in the sidebar.</div>\n".to_owned()
    };

    let active_catalog: &[RuleCatalogEntry] = if options.catalog.is_empty() {
        boardproof_rules::all_rule_catalog()
    } else {
        &options.catalog
    };
    let brand = options
        .display_name
        .as_deref()
        .unwrap_or_else(|| display_name_for_tool(&report.tool));
    let engines = filterable_engines(report, &options.filter_engines);
    let mut engine_filter_buttons = String::new();
    for engine_id in &engines {
        let _ = write!(
            engine_filter_buttons,
            "\n<button type=\"button\" data-filter-engine=\"{}\">{}</button>",
            escape_html(engine_id),
            escape_html(&engine_id.to_ascii_uppercase()),
        );
    }

    let cards_html = render_diagnostic_cards(report);
    let (matrix_html, rule_count) =
        render_rule_matrix(report, &options.executed_rules, active_catalog);
    let waived_html = render_waived_drawer(report);

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\">\n\
<title>{brand} Report — {entry}</title>\n\
<style>\n\
:root{{--bg:#0d1117;--panel:#161b22;--panel2:#1c2128;--border:#30363d;--text:#e6edf3;--muted:#8b949e;--err:#ef4444;--warn:#f59e0b;--info:#38bdf8;--pass:#22c55e;--waived:#94a3b8;}}\n\
*{{box-sizing:border-box;}}\n\
html,body{{height:100%;overflow:hidden;}}\n\
body{{margin:0;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:var(--bg);color:var(--text);display:flex;flex-direction:column;height:100vh;}}\n\
header{{flex:0 0 auto;background:var(--panel);border-bottom:1px solid var(--border);padding:0.55rem 0.9rem;display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:0.65rem;}}\n\
.brand{{display:flex;align-items:center;gap:0.65rem;}}\n\
.brand h1{{margin:0;font-size:1.0rem;letter-spacing:0.01em;}}\n\
.meta-bar{{display:flex;flex-wrap:wrap;gap:0.75rem;font-size:0.8rem;color:var(--muted);align-items:center;}}\n\
.meta-bar strong{{color:var(--text);}}\n\
.meta-bar code{{background:var(--panel2);padding:0.1rem 0.35rem;border-radius:4px;color:var(--text);}}\n\
.notices{{flex:0 0 auto;display:flex;flex-wrap:wrap;gap:0.5rem;padding:0.35rem 0.9rem;background:#131820;border-bottom:1px solid var(--border);font-size:0.78rem;}}\n\
.notices:empty{{display:none;}}\n\
.notice{{padding:0.12rem 0.45rem;border-radius:4px;}}\n\
.notice.warn{{background:rgba(245,158,11,0.16);color:#fbbf24;border:1px solid rgba(245,158,11,0.35);}}\n\
.notice.info{{background:rgba(56,189,248,0.15);color:#7dd3fc;border:1px solid rgba(56,189,248,0.35);}}\n\
.pill{{display:inline-block;padding:0.12rem 0.45rem;border-radius:999px;font-weight:700;font-size:0.72rem;text-transform:uppercase;letter-spacing:0.03em;}}\n\
.pill.pass{{background:rgba(34,197,94,0.18);color:#4ade80;border:1px solid rgba(34,197,94,0.4);}}\n\
.pill.fail,.pill.error{{background:rgba(239,68,68,0.18);color:#f87171;border:1px solid rgba(239,68,68,0.4);}}\n\
.pill.warning{{background:rgba(245,158,11,0.18);color:#fbbf24;border:1px solid rgba(245,158,11,0.4);}}\n\
.pill.info{{background:rgba(56,189,248,0.18);color:#7dd3fc;border:1px solid rgba(56,189,248,0.4);}}\n\
.pill.waived,.pill.skipped{{background:rgba(148,163,184,0.16);color:#cbd5e1;border:1px solid rgba(148,163,184,0.35);}}\n\
main{{display:grid;grid-template-columns:minmax(0,1fr) 430px;flex:1 1 auto;min-height:0;overflow:hidden;}}\n\
@media(max-width:860px){{html,body{{height:auto;overflow:auto;}}main{{grid-template-columns:1fr;overflow:visible;}}.stage{{min-height:55vh;}}.sidebar{{max-height:70vh;}}}}\n\
.stage{{position:relative;display:flex;flex-direction:column;background:#080b10;border-right:1px solid var(--border);min-height:0;overflow:hidden;}}\n\
.toolbar{{flex:0 0 auto;display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:0.5rem;padding:0.45rem 0.7rem;background:var(--panel);border-bottom:1px solid var(--border);}}\n\
.btn-group{{display:flex;flex-wrap:wrap;gap:0.35rem;align-items:center;}}\n\
button{{background:var(--panel2);color:var(--text);border:1px solid var(--border);border-radius:6px;padding:0.25rem 0.55rem;font-size:0.78rem;cursor:pointer;display:inline-flex;align-items:center;gap:0.35rem;}}\n\
button:hover{{border-color:#58a6ff;}}\n\
button.active{{background:#1f324d;border-color:#58a6ff;color:#fff;}}\n\
.swatch{{width:9px;height:9px;border-radius:2px;display:inline-block;}}\n\
.viewport{{position:relative;flex:1 1 auto;min-height:0;overflow:hidden;cursor:grab;user-select:none;}}\n\
.viewport.dragging{{cursor:grabbing;}}\n\
#bp-svg{{width:100%;height:100%;display:block;}}\n\
.overlay-item{{cursor:pointer;}}\n\
.ov-pin-scale{{transform-box:view-box;transform-origin:0 0;transform:scale(var(--bp-pin-scale,1));}}\n\
.overlay-item.active .ov-halo{{fill-opacity:0.06;stroke-width:0.38;}}\n\
.overlay-item.active .ov-pin{{stroke:#fff;}}\n\
.overlay-item.active .ov-line,.overlay-item.active .ov-poly{{filter:drop-shadow(0 0 0.8px #fff);}}\n\
.coords{{position:absolute;bottom:0.55rem;left:0.7rem;background:rgba(13,17,23,0.88);border:1px solid var(--border);border-radius:6px;padding:0.2rem 0.5rem;font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:0.74rem;color:var(--muted);pointer-events:none;}}\n\
.sch-only-banner{{position:absolute;top:1rem;left:50%;transform:translateX(-50%);background:rgba(22,27,34,0.94);border:1px solid var(--border);border-radius:8px;padding:0.7rem 1rem;font-size:0.85rem;color:var(--muted);z-index:2;}}\n\
.sidebar{{display:flex;flex-direction:column;background:var(--panel);min-height:0;overflow:hidden;}}\n\
.sidebar-tabs{{flex:0 0 auto;display:grid;grid-template-columns:repeat(3,1fr);gap:0.25rem;padding:0.45rem 0.6rem;background:var(--bg);border-bottom:1px solid var(--border);}}\n\
.sidebar-tabs button{{justify-content:center;padding:0.35rem 0.4rem;font-weight:600;font-size:0.76rem;}}\n\
.tab-panel{{display:none;flex:1 1 auto;min-height:0;overflow:hidden;}}\n\
.tab-panel.active{{display:flex;flex-direction:column;}}\n\
.filters{{flex:0 0 auto;padding:0.6rem 0.7rem;border-bottom:1px solid var(--border);display:flex;flex-direction:column;gap:0.45rem;}}\n\
.filter-row{{display:flex;flex-wrap:wrap;gap:0.3rem;align-items:center;}}\n\
#bp-search{{width:100%;background:var(--bg);color:var(--text);border:1px solid var(--border);border-radius:6px;padding:0.4rem 0.6rem;font-size:0.82rem;}}\n\
.count-bar{{font-size:0.75rem;color:var(--muted);display:flex;justify-content:space-between;}}\n\
.diag-list{{flex:1 1 auto;min-height:0;overflow-y:auto;padding:0.5rem 0.65rem;display:flex;flex-direction:column;gap:0.45rem;}}\n\
.panel-scroll{{flex:1 1 auto;min-height:0;overflow:auto;padding:0.6rem 0.75rem;}}\n\
.panel-title{{margin:0 0 0.55rem 0;font-size:0.86rem;color:var(--text);}}\n\
.diag-card{{background:var(--panel2);border:1px solid var(--border);border-radius:8px;padding:0.55rem 0.65rem;cursor:pointer;transition:border-color .12s;}}\n\
.diag-card:hover{{border-color:#58a6ff;}}\n\
.diag-card.selected{{border-color:#58a6ff;background:#1a2433;}}\n\
.card-head{{display:flex;align-items:center;gap:0.35rem;flex-wrap:wrap;margin-bottom:0.28rem;}}\n\
.idx-num{{font-family:ui-monospace,Consolas,monospace;font-size:0.74rem;color:var(--muted);}}\n\
.rule-code{{font-size:0.78rem;color:#93c5fd;}}\n\
.subtype-badge{{font-size:0.7rem;padding:0.06rem 0.36rem;border-radius:4px;background:rgba(147,197,253,0.12);color:#bfdbfe;border:1px solid rgba(147,197,253,0.28);}}\n\
.scope{{margin-left:auto;font-size:0.74rem;color:var(--muted);}}\n\
.card-title{{font-size:0.82rem;line-height:1.35;margin-bottom:0.25rem;}}\n\
.card-subtitle{{font-size:0.74rem;color:var(--muted);margin-top:0.15rem;}}\n\
.card-loc{{font-size:0.74rem;color:var(--muted);word-break:break-all;}}\n\
.card-chips{{display:flex;flex-wrap:wrap;gap:0.3rem;margin-top:0.3rem;}}\n\
.chip{{font-size:0.71rem;background:var(--bg);border:1px solid var(--border);border-radius:4px;padding:0.08rem 0.35rem;color:#c9d1d9;}}\n\
.card-detail{{display:none;margin-top:0.45rem;padding-top:0.45rem;border-top:1px solid var(--border);font-size:0.78rem;}}\n\
.diag-card.selected .card-detail{{display:block;}}\n\
.card-fix{{margin:0 0 0.4rem 0;color:#cbd5e1;}}\n\
.metrics{{display:grid;grid-template-columns:auto 1fr;gap:0.15rem 0.6rem;margin:0.35rem 0;font-family:ui-monospace,Consolas,monospace;font-size:0.72rem;}}\n\
.metrics dt{{color:var(--muted);}}.metrics dd{{margin:0;color:var(--text);}}\n\
.card-foot{{display:flex;align-items:center;justify-content:space-between;gap:0.5rem;margin-top:0.4rem;flex-wrap:wrap;}}\n\
.fp{{font-size:0.72rem;color:var(--muted);}}\n\
.waiver-note{{margin:0.3rem 0 0 0;color:#cbd5e1;font-size:0.76rem;}}\n\
.empty-state{{padding:1.25rem;text-align:center;color:var(--muted);font-size:0.86rem;}}\n\
.audit-table{{width:100%;border-collapse:collapse;font-size:0.76rem;}}\n\
.audit-table th,.audit-table td{{border-top:1px solid var(--border);padding:0.35rem 0.45rem;text-align:left;vertical-align:top;}}\n\
.audit-table th{{color:var(--muted);font-weight:600;position:sticky;top:0;background:var(--panel);}}\n\
.muted{{color:var(--muted);}}\n\
footer{{flex:0 0 auto;padding:0.38rem 0.9rem;font-size:0.72rem;color:var(--muted);border-top:1px solid var(--border);background:var(--panel);}}\n\
</style>\n\
</head>\n\
<body>\n\
<header>\n\
  <div class=\"brand\"><h1>{brand} v{version}</h1><span class=\"pill {status_class}\">{status_label}</span></div>\n\
  <div class=\"meta-bar\">\n\
    <span><strong>Project:</strong> <code>{entry}</code></span>\n\
    <span><strong>KiCad:</strong> {kicad}</span>\n\
    <span><strong>Layers:</strong> {layers}L</span>\n\
    <span><strong>Copper:</strong> {copper}</span>\n\
    <span><strong>Variant:</strong> {variant}</span>\n\
    <span><strong>Fabs:</strong> {fabs}</span>\n\
    {stats_line}\n\
  </div>\n\
</header>\n\
<div class=\"notices\">{notices}</div>\n\
<main>\n\
  <section class=\"stage\" aria-label=\"Board viewport\">\n\
    <div class=\"toolbar\">\n\
      <div class=\"btn-group\">\n\
        <button type=\"button\" id=\"bp-zoom-in\" title=\"Zoom in (+)\">+</button>\n\
        <button type=\"button\" id=\"bp-zoom-out\" title=\"Zoom out (-)\">&minus;</button>\n\
        <button type=\"button\" id=\"bp-zoom-fit\" title=\"Reset view (0)\">Fit</button>\n\
      </div>\n\
      <div class=\"btn-group\" aria-label=\"Layer visibility\">\n\
        {layer_buttons}\n\
      </div>\n\
    </div>\n\
    <div id=\"bp-viewport\" class=\"viewport\">\n\
      {viewport_banner}{svg_markup}\n\
      <div id=\"bp-coords\" class=\"coords\">X 0.00 mm, Y 0.00 mm</div>\n\
    </div>\n\
  </section>\n\
  <aside class=\"sidebar\" aria-label=\"Inspector\">\n\
    <div class=\"sidebar-tabs\" role=\"tablist\">\n\
      <button type=\"button\" role=\"tab\" class=\"active\" data-tab=\"findings\" aria-selected=\"true\">Findings ({total_all})</button>\n\
      <button type=\"button\" role=\"tab\" data-tab=\"matrix\" aria-selected=\"false\">Rules ({rule_count})</button>\n\
      <button type=\"button\" role=\"tab\" data-tab=\"waived\" aria-selected=\"false\">Waived ({waived})</button>\n\
    </div>\n\
    <div class=\"tab-panel active\" data-tab-panel=\"findings\">\n\
      <div class=\"filters\">\n\
        <input id=\"bp-search\" type=\"search\" placeholder=\"Search rule, net, RefDes, or message...\" aria-label=\"Filter findings\">\n\
        <div class=\"filter-row\">\n\
          <button type=\"button\" class=\"active\" data-filter-engine=\"all\">All</button>{engine_filter_buttons}\n\
        </div>\n\
        <div class=\"filter-row\">\n\
          <button type=\"button\" class=\"active\" data-filter-sev=\"all\">All ({total_all})</button>\n\
          <button type=\"button\" data-filter-sev=\"error\">Error ({errors})</button>\n\
          <button type=\"button\" data-filter-sev=\"warning\">Warn ({warnings})</button>\n\
          <button type=\"button\" data-filter-sev=\"info\">Info ({info})</button>\n\
          <button type=\"button\" data-filter-sev=\"waived\">Waived ({waived})</button>\n\
        </div>\n\
        <div class=\"count-bar\"><span id=\"bp-visible-count\">Showing {total_all} of {total_all}</span><span>Click any finding to locate</span></div>\n\
      </div>\n\
      <div class=\"diag-list\">\n\
        {cards_html}\n\
      </div>\n\
    </div>\n\
    <div class=\"tab-panel\" data-tab-panel=\"matrix\">\n\
      {matrix_html}\n\
    </div>\n\
    <div class=\"tab-panel\" data-tab-panel=\"waived\">\n\
      {waived_html}\n\
    </div>\n\
  </aside>\n\
</main>\n\
<footer>{disclaimer}</footer>\n\
<script id=\"bp-data\" type=\"application/json\">{data_json}</script>\n\
<script>{viewer_js}</script>\n\
</body>\n\
</html>\n",
        brand = escape_html(brand),
        entry = escape_html(&report.project.entry),
        version = escape_html(&report.tool.version),
        status_class = status_class,
        status_label = status_label,
        kicad = escape_html(&report.project.kicad_version_detected),
        layers = report.project.copper_layers,
        copper = escape_html(&copper_label),
        variant = escape_html(&report.project.variant),
        fabs = escape_html(&fabs),
        stats_line = stats_line,
        notices = notices,
        layer_buttons = layer_buttons,
        viewport_banner = viewport_banner,
        svg_markup = board.markup,
        total_all = report.diagnostics.len() + report.waived_diagnostics.len(),
        rule_count = rule_count,
        engine_filter_buttons = engine_filter_buttons,
        errors = report.summary.errors,
        warnings = report.summary.warnings,
        info = report.summary.info,
        waived = report.summary.waived,
        cards_html = cards_html,
        matrix_html = matrix_html,
        waived_html = waived_html,
        disclaimer = escape_html(&report.disclaimer),
        data_json = data_json,
        viewer_js = VIEWER_JS,
    )
}

/// Render a minimal, deterministic, strictly offline HTML summary table without
/// board SVG geometry (retained for lightweight report-only callers).
#[must_use]
pub fn render_html_stub(report: &ReportV1) -> String {
    let status_label = match report.summary.status {
        RunStatus::Pass => "PASS",
        RunStatus::Fail => "FAIL",
    };
    let status_class = match report.summary.status {
        RunStatus::Pass => "pass",
        RunStatus::Fail => "fail",
    };

    let mut rows = String::new();
    if report.diagnostics.is_empty() {
        rows.push_str("<tr><td colspan=\"5\">No active issues found.</td></tr>");
    } else {
        for diag in &report.diagnostics {
            let sev = match diag.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            let loc = match diag.location.line {
                Some(line) => format!("{}:{line} ({})", diag.location.file, diag.location.scope),
                None => format!("{} ({})", diag.location.file, diag.location.scope),
            };
            let tooltip = boardproof_rules::find_rule_catalog(&diag.rule_id)
                .filter(|entry| entry.engine == "thm")
                .map(|entry| format!(" title=\"{}\"", escape_html(entry.thresholds_and_equations)))
                .unwrap_or_default();
            let _ = writeln!(
                rows,
                "<tr><td><span class=\"badge {sev}\">{sev}</span></td><td><code{tooltip}>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&diag.rule_id),
                escape_html(&loc),
                finding_detail(diag),
                escape_html(&diag.remediation),
            );
        }
    }

    let mut waived_section = String::new();
    if !report.waived_diagnostics.is_empty() {
        waived_section.push_str("<h2>Waived Findings Audit</h2><table><thead><tr><th>Rule</th><th>Scope</th><th>Detail</th><th>Reason</th><th>Expires</th></tr></thead><tbody>");
        for diag in &report.waived_diagnostics {
            if let Some(w) = &diag.waiver {
                let _ = writeln!(
                    waived_section,
                    "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    escape_html(&diag.rule_id),
                    escape_html(&diag.location.scope),
                    finding_detail(diag),
                    escape_html(&w.reason),
                    escape_html(w.expires.as_deref().unwrap_or("—")),
                );
            }
        }
        waived_section.push_str("</tbody></table>");
    }

    let brand = display_name_for_tool(&report.tool);
    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
<title>{brand} Report — {entry}</title>\n\
<style>\n\
body{{font-family:system-ui,-apple-system,sans-serif;margin:2rem;color:#111827;background:#f9fafb;}}\n\
header{{display:flex;align-items:center;gap:1rem;margin-bottom:1.5rem;}}\n\
.badge{{display:inline-block;padding:0.15rem 0.5rem;border-radius:4px;font-weight:600;font-size:0.8rem;text-transform:uppercase;}}\n\
.pass{{background:#dcfce7;color:#166534;}}.fail{{background:#fee2e2;color:#991b1b;}}\n\
.error{{background:#fee2e2;color:#991b1b;}}.warning{{background:#fef3c7;color:#92400e;}}.info{{background:#e0f2fe;color:#075985;}}\n\
table{{width:100%;border-collapse:collapse;background:#fff;margin:1rem 0;}}\n\
th,td{{border:1px solid #e5e7eb;padding:0.5rem 0.75rem;text-align:left;vertical-align:top;}}\n\
th{{background:#f3f4f6;}}\n\
footer{{margin-top:2rem;font-size:0.85rem;color:#4b5563;}}\n\
</style>\n\
</head>\n\
<body>\n\
<header><h1>{brand} v{version}</h1><span class=\"badge {status_class}\">{status_label}</span></header>\n\
<p><strong>Project:</strong> <code>{entry}</code> | <strong>KiCad:</strong> {kicad} | <strong>Layers:</strong> {layers} | <strong>Variant:</strong> {variant} | <strong>Fabs:</strong> {fabs}</p>\n\
<p><strong>Summary:</strong> {errors} errors, {warnings} warnings, {info} info ({waived} waived)</p>\n\
<h2>Findings</h2>\n\
<table><thead><tr><th>Severity</th><th>Rule</th><th>Location</th><th>Detail</th><th>Fix</th></tr></thead><tbody>\n\
{rows}</tbody></table>\n\
{waived_section}\n\
<footer>{disclaimer}</footer>\n\
</body>\n\
</html>\n",
        brand = escape_html(brand),
        entry = escape_html(&report.project.entry),
        version = escape_html(&report.tool.version),
        status_class = status_class,
        status_label = status_label,
        kicad = escape_html(&report.project.kicad_version_detected),
        layers = report.project.copper_layers,
        variant = escape_html(&report.project.variant),
        fabs = escape_html(&report.project.fabrication_summary()),
        errors = report.summary.errors,
        warnings = report.summary.warnings,
        info = report.summary.info,
        waived = report.summary.waived,
        rows = rows,
        waived_section = waived_section,
        disclaimer = escape_html(&report.disclaimer),
    )
}
