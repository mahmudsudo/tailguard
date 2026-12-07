//! Share cards: a 1200x630 SVG summary of a verdict, plus the small HTML page
//! that gives chat apps a title and description when the link is pasted.

use crate::scoring::Verdict;
use crate::{Report, ATTRIBUTION};

const FONT: &str = "system-ui, -apple-system, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif";

pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Greedy word wrap on character counts, at most `max_lines` lines.
fn wrap(s: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            *last = clip(&format!("{last} …"), width);
        }
    }
    lines
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn short(mint: &str) -> String {
    if mint.chars().count() > 14 {
        let head: String = mint.chars().take(6).collect();
        let tail: String = mint.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        format!("{head}…{tail}")
    } else {
        mint.to_string()
    }
}

fn palette(v: Verdict) -> (&'static str, &'static str) {
    match v {
        Verdict::Go => ("#e6f6ee", "#0f8a4f"),
        Verdict::Caution => ("#fff3dc", "#a15c00"),
        Verdict::NoGo => ("#fde8e6", "#c4281c"),
    }
}

pub fn svg(r: &Report) -> String {
    let v = r.assessment.verdict;
    let (bg, accent) = palette(v);
    let score = r.assessment.score;
    let bar = (1080.0 * score.max(2) as f64 / 100.0).round() as u32;
    let mut out = String::new();
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1200\" height=\"630\" viewBox=\"0 0 1200 630\" role=\"img\" aria-label=\"Tailguard verdict: {} {}/100\">",
        esc(&v.to_string()),
        score
    ));
    out.push_str(&format!("<rect width=\"1200\" height=\"630\" fill=\"{bg}\"/>"));
    out.push_str(&format!(
        "<g font-family=\"{FONT}\" fill=\"#14171f\">\
<text x=\"60\" y=\"88\" font-size=\"38\" font-weight=\"700\">Tailguard</text>\
<text x=\"1140\" y=\"88\" font-size=\"26\" fill=\"#5b6475\" text-anchor=\"end\">{}</text>\
<text x=\"60\" y=\"235\" font-size=\"120\" font-weight=\"800\" fill=\"{accent}\">{}</text>\
<text x=\"1140\" y=\"235\" font-size=\"72\" font-weight=\"700\" text-anchor=\"end\">{score}<tspan font-size=\"34\" fill=\"#5b6475\">/100</tspan></text>",
        esc(&short(&r.mint)),
        esc(&v.to_string()),
    ));
    out.push_str(&format!(
        "<rect x=\"60\" y=\"268\" width=\"1080\" height=\"16\" rx=\"8\" fill=\"#14171f\" fill-opacity=\"0.12\"/>\
<rect x=\"60\" y=\"268\" width=\"{bar}\" height=\"16\" rx=\"8\" fill=\"{accent}\"/>"
    ));
    let mut y = 350;
    for line in wrap(&r.headline, 62, 2) {
        out.push_str(&format!("<text x=\"60\" y=\"{y}\" font-size=\"34\">{}</text>", esc(&line)));
        y += 44;
    }
    let mut reasons: Vec<_> = r.assessment.reasons.iter().collect();
    reasons.sort_by(|a, b| b.penalty.cmp(&a.penalty));
    y = 460;
    if reasons.is_empty() {
        out.push_str(&format!(
            "<text x=\"60\" y=\"{y}\" font-size=\"28\" fill=\"#5b6475\">Nothing to flag.</text>"
        ));
    }
    for reason in reasons.iter().take(3) {
        let msg = capitalize(&reason.message);
        out.push_str(&format!(
            "<text x=\"60\" y=\"{y}\" font-size=\"28\"><tspan fill=\"{accent}\" font-weight=\"700\">&#8722;{}</tspan>  {}</text>",
            reason.penalty,
            esc(&clip(&msg, 66))
        ));
        y += 40;
    }
    let attribution = r.data_by.unwrap_or("Demo data, not real tokens");
    out.push_str(&format!(
        "<text x=\"60\" y=\"600\" font-size=\"22\" fill=\"#5b6475\">{} · Not financial advice</text></g></svg>",
        esc(attribution)
    ));
    debug_assert!(!ATTRIBUTION.is_empty());
    out
}

/// A tiny page for link previews that sends people on to the app.
/// `origin` must already be checked (`https://host`); `mint` is validated by the caller.
pub fn share_page(r: &Report, origin: &str) -> String {
    let v = r.assessment.verdict;
    let title = format!("Tailguard: {v} {}/100 for {}", r.assessment.score, short(&r.mint));
    let mut desc = r.headline.clone();
    if let Some(top) = r.assessment.reasons.iter().max_by_key(|x| x.penalty) {
        desc.push_str(&format!(" Biggest warning: {}.", top.message));
    }
    let url = format!("{origin}/#token={}", r.mint);
    let image = format!("{origin}/card/{}", r.mint);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>{t}</title>\
<meta name=\"description\" content=\"{d}\">\
<meta property=\"og:type\" content=\"website\">\
<meta property=\"og:title\" content=\"{t}\">\
<meta property=\"og:description\" content=\"{d}\">\
<meta property=\"og:url\" content=\"{u}\">\
<meta property=\"og:image\" content=\"{i}\">\
<meta name=\"twitter:card\" content=\"summary_large_image\">\
<meta http-equiv=\"refresh\" content=\"0;url=/#token={m}\">\
</head><body><p><a href=\"/#token={m}\">Open the full Tailguard report</a></p></body></html>",
        t = esc(&title),
        d = esc(&desc),
        u = esc(&url),
        i = esc(&image),
        m = esc(&r.mint),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn card_shows_verdict_score_and_top_reasons() {
        let r = demo::report(demo::RISKY);
        let svg = svg(&r);
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        assert!(svg.contains("NO-GO"));
        assert!(svg.contains(&format!(">{}<tspan", r.assessment.score)));
        assert_eq!(svg.matches("&#8722;").count(), 3);
        assert!(svg.contains("Demo data"));
    }

    #[test]
    fn healthy_token_card_says_nothing_to_flag_or_lists_few_reasons() {
        let svg = svg(&demo::report(demo::SAFE));
        assert!(svg.contains("GO"));
        assert!(svg.matches("&#8722;").count() <= 3);
    }

    #[test]
    fn live_data_cards_carry_the_attribution() {
        let mut r = demo::report(demo::SAFE);
        r.data_by = Some(ATTRIBUTION);
        assert!(svg(&r).contains("Data by CoinGecko API"));
    }

    #[test]
    fn untrusted_text_is_escaped() {
        let mut r = demo::report(demo::RISKY);
        r.headline = "<script>alert(1)</script> & \"quotes\"".to_string();
        r.assessment.reasons[0].message = "</text><script>x</script>".to_string();
        let s = svg(&r);
        assert!(!s.contains("<script"));
        assert!(!s.contains("</text><script"));
        let page = share_page(&r, "https://x.example");
        assert!(!page.contains("<script"));
        assert!(page.contains("&lt;script&gt;"));
    }

    #[test]
    fn long_headlines_wrap_to_two_lines() {
        let lines = wrap(&"word ".repeat(60), 62, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.chars().count() <= 62));
        assert!(lines[1].ends_with('…'));
    }

    #[test]
    fn share_page_has_preview_tags_and_redirect() {
        let r = demo::report(demo::CAUTION);
        let page = share_page(&r, "https://tailguard.example");
        assert!(page.contains("og:title"));
        assert!(page.contains("CAUTION"));
        assert!(page.contains(&format!("https://tailguard.example/card/{}", r.mint)));
        assert!(page.contains(&format!("url=/#token={}", r.mint)));
    }
}
