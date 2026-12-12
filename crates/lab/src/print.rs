//! Human-readable output.

use lab_arena::{Cores, MatchProgress, MatchReport, Matrix, Scorecard, ScorecardRow};
use lab_ledger::{AiRecord, MatchRecord, StoredFight, SuiteRecord};
use serde::Serialize;

/// Pretty JSON on stdout.
pub fn json<T: Serialize + ?Sized>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("error: {e}"),
    }
}

pub fn ais(ais: &[AiRecord]) {
    println!(
        "{:<5} {:<20} {:<16} {:<14} {:>5} {:>8}  added",
        "id", "names", "hash", "entry", "files", "bytes"
    );
    for a in ais {
        println!(
            "{:<5} {:<20} {:<16} {:<14} {:>5} {:>8}  {}",
            format!("#{}", a.id),
            if a.names.is_empty() {
                a.source.clone().unwrap_or_else(|| "-".to_owned())
            } else {
                a.names.join(",")
            },
            &a.hash[..16],
            a.entry,
            a.files,
            a.size,
            short_time(&a.created_at)
        );
    }
}

pub fn suites(suites: &[SuiteRecord]) {
    println!(
        "{:<5} {:<24} {:<8} {:<16} {:>6}  added",
        "id", "name", "type", "hash", "builds"
    );
    for s in suites {
        let builds = s.content["builds"].as_array().map_or(0, Vec::len);
        println!(
            "{:<5} {:<24} {:<8} {:<16} {:>6}  {}",
            format!("#{}", s.id),
            s.name,
            s.fight_type,
            &s.hash[..16],
            builds,
            short_time(&s.created_at)
        );
    }
}

fn short_time(t: &str) -> &str {
    t.get(..16).unwrap_or(t)
}

pub fn progress(p: &MatchProgress) {
    let e = &p.estimate;
    let mut line = format!(
        "\r  {:>6} pairs · score {:.3} · Elo {:+.1} [{:+.1}, {:+.1}]",
        p.pairs, e.score, e.elo, e.elo_low, e.elo_high
    );
    if let (Some((up, down)), Some((lo, hi))) = (p.llr, p.bounds) {
        line.push_str(&format!(" · LLR {up:+.2}"));
        if let Some(d) = down {
            line.push_str(&format!(" / {d:+.2}"));
        }
        line.push_str(&format!(" [{lo:.2}, {hi:.2}]"));
    }
    line.push_str(&format!(" · {:.0} fights/s", p.fights_per_s));
    eprintln!("{line}");
}

/// ` · cores A/B` when a match overrides cores, nothing otherwise.
fn cores(c: &Cores) -> String {
    if c.is_none() {
        String::new()
    } else {
        format!(" · {}", c.describe())
    }
}

pub fn match_report(r: &MatchReport) {
    println!(
        "match #{} · {} vs {} on {} ({}){}",
        r.match_id,
        r.a,
        r.b,
        r.suite,
        r.fight_type,
        cores(&r.cores)
    );
    println!(
        "  status {:?}{}",
        r.status,
        r.verdict_text
            .as_ref()
            .map_or(String::new(), |v| format!(": {v}"))
    );
    println!(
        "  {} fights ({} pairs): {} +{} ={} -{} · score {:.3} · Elo {:+.1} ± {:.1} [{:+.1}, {:+.1}]",
        r.fights,
        r.pairs,
        r.a,
        r.wins,
        r.draws,
        r.losses,
        r.estimate.score,
        r.estimate.elo,
        r.estimate.elo_error(),
        r.estimate.elo_low,
        r.estimate.elo_high
    );
    let p = r.pentanomial.0;
    println!(
        "  pairs by {}'s points{}: 0:{} ½:{} 1:{} 1½:{} 2:{}",
        r.a,
        if r.scores.is_some() { " (rounded)" } else { "" },
        p[0],
        p[1],
        p[2],
        p[3],
        p[4]
    );
    if let Some(br) = &r.royale {
        println!(
            "  battle royales of {}: mean rank {} {:.2}, {} {:.2} · won by {} {}, by {} {}",
            br.players, r.a, br.a_mean_rank, r.b, br.b_mean_rank, r.a, br.a_won, r.b, br.b_won
        );
    }
    if let Some(c) = &r.chests {
        println!(
            "  chests: {} in {} fights · killed by {} {}, by {} {}, {} not killed · leeks they killed: {} {}, {} {}",
            c.chests,
            c.fights,
            r.a,
            c.a_killed,
            r.b,
            c.b_killed,
            c.chests.saturating_sub(c.a_killed + c.b_killed),
            r.a,
            c.a_victims,
            r.b,
            c.b_victims
        );
    }
    if let (Some((up, down)), Some((lo, hi))) = (r.llr, r.bounds) {
        println!(
            "  LLR {up:+.3}{} (bounds {lo:.3}, {hi:.3})",
            down.map_or(String::new(), |d| format!(", mirror {d:+.3}"))
        );
    }
    println!(
        "  {:.1} turns/fight · ops/turn {} {:.0}, {} {:.0} · max ops {} {}, {} {} · errors {} {}, {} {}",
        r.avg_turns,
        r.a,
        r.a_ops_per_turn,
        r.b,
        r.b_ops_per_turn,
        r.a,
        r.a_max_ops,
        r.b,
        r.b_max_ops,
        r.a,
        r.a_errors,
        r.b,
        r.b_errors
    );
    println!(
        "  {:.1} s · {:.1} fights/s · {} · {} · data {} · engine {}",
        r.elapsed_s,
        r.fights_per_s,
        threads(r.threads),
        r.ai_mode,
        r.data_version,
        r.engine_version
    );
}

fn row(r: &ScorecardRow) {
    let e = &r.estimate;
    println!(
        "{:<7} {:<22} {:<12} {:>6} {:>14} {:>6.3} {:>16} {:>6.1} {:>9.0} {:>9.0} {:>9} {:>9.0} {:>5}",
        r.fight_type,
        r.suite,
        r.opponent,
        r.fights,
        format!("{}/{}/{}", r.wins, r.draws, r.losses),
        e.score,
        format!("{:+.0} ± {:.0}", e.elo, e.elo_error()),
        r.avg_turns,
        r.ops_per_turn.mean,
        r.ops_per_turn.p95,
        r.max_run_ops,
        r.opponent_ops_per_turn,
        r.errors
    );
    if let Some(rank) = r.mean_rank {
        println!("{:<7} {:<22} mean rank of its leeks {rank:.2}", "", "");
    }
}

pub fn scorecard(c: &Scorecard) {
    println!(
        "scorecard of {} ({}) · data {} · engine {}",
        c.ai,
        &c.ai_hash[..c.ai_hash.len().min(16)],
        c.data_versions.join(","),
        c.engine_versions.join(",")
    );
    println!(
        "{:<7} {:<22} {:<12} {:>6} {:>14} {:>6} {:>16} {:>6} {:>9} {:>9} {:>9} {:>9} {:>5}",
        "type",
        "suite",
        "vs",
        "fights",
        "W/D/L",
        "score",
        "Elo ± 95%",
        "turns",
        "ops/turn",
        "p95",
        "max run",
        "opp o/t",
        "errs"
    );
    for r in &c.rows {
        row(r);
    }
    // A fight type's total only when it has several lines.
    for t in &c.totals {
        if c.rows
            .iter()
            .filter(|r| r.fight_type == t.fight_type)
            .count()
            > 1
        {
            row(t);
        }
    }
}

pub fn matrix(m: &Matrix) {
    let w = m.ais.iter().map(String::len).max().unwrap_or(4).max(6);
    print!("{:<w$}", "");
    for a in &m.ais {
        print!(" {a:>w$}");
    }
    println!(" {:>16}", "Elo (BT) ± 95%");
    for (i, a) in m.ais.iter().enumerate() {
        print!("{a:<w$}");
        for s in &m.score[i] {
            match s {
                Some(s) => print!(" {:>w$}", format!("{s:.3}")),
                None => print!(" {:>w$}", "-"),
            }
        }
        let r = m.ratings[i];
        println!(" {:>16}", format!("{:+.0} ± {:.0}", r.elo, r.error));
    }
}

pub fn matches(ms: &[MatchRecord]) {
    println!(
        "{:<6} {:<5} {:<14} {:<14} {:<20} {:>7} {:<10} {:<10}  verdict",
        "id", "kind", "A", "B", "suite", "fights", "status", "mode"
    );
    for m in ms {
        println!(
            "{:<6} {:<5} {:<14} {:<14} {:<20} {:>7} {:<10} {:<10}  {}",
            format!("#{}", m.id),
            m.kind,
            m.ai_a_label,
            m.ai_b_label,
            m.suite,
            m.fights,
            m.status,
            m.ai_mode,
            match (record_cores(m), m.verdict.as_deref()) {
                (c, v) if c.is_none() => v.unwrap_or("").to_owned(),
                (c, Some(v)) => format!("{} · {v}", c.describe()),
                (c, None) => c.describe(),
            }
        );
    }
}

/// The cores overrides recorded with a match's parameters.
fn record_cores(m: &MatchRecord) -> Cores {
    m.params
        .get("cores")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
        .unwrap_or_default()
}

pub fn match_record(m: &MatchRecord) {
    let overrides = record_cores(m);
    println!(
        "match #{} ({}) · {} vs {} on {} · {} · {}{}",
        m.id,
        m.kind,
        m.ai_a_label,
        m.ai_b_label,
        m.suite,
        m.ai_mode,
        threads(usize::try_from(m.threads).unwrap_or(0)),
        cores(&overrides)
    );
    println!(
        "  status {} · {} fights · data {} · engine {} · {} → {}",
        m.status,
        m.fights,
        m.data_version,
        m.engine_version,
        short_time(&m.started_at),
        m.finished_at.as_deref().map_or("…", short_time)
    );
    if let Some(v) = &m.verdict {
        println!("  {v}");
    }
    if let Some(s) = &m.summary
        && let Ok(r) = serde_json::from_value::<MatchReport>(s.clone())
    {
        println!(
            "  +{} ={} -{} · score {:.3} · Elo {:+.1} [{:+.1}, {:+.1}] · {:.1} fights/s",
            r.wins,
            r.draws,
            r.losses,
            r.estimate.score,
            r.estimate.elo,
            r.estimate.elo_low,
            r.estimate.elo_high,
            r.fights_per_s
        );
    }
}

pub fn fights(fs: &[StoredFight]) {
    println!(
        "{:>5} {:<4} {:>11} {:>8} {:>8} {:>6} {:>6} {:>10} {:>10} {:>8}",
        "pair", "swap", "seed", "side1", "side2", "winner", "turns", "ops1", "ops2", "µs"
    );
    for f in fs {
        let r = &f.fight;
        println!(
            "{:>5} {:<4} {:>11} {:>8} {:>8} {:>6} {:>6} {:>10} {:>10} {:>8}",
            r.pair_index,
            if r.swapped { "yes" } else { "" },
            r.seed,
            format!("#{}", r.ai_side1),
            format!("#{}", r.ai_side2),
            match r.winner {
                0 => "draw".to_owned(),
                w => w.to_string(),
            },
            r.turns,
            r.ops[0],
            r.ops[1],
            r.duration_us
        );
    }
}

/// `N threads`, or `distributed` (0: played by `lab worker` processes).
fn threads(n: usize) -> String {
    if n == 0 {
        "distributed".to_owned()
    } else {
        format!("{n} threads")
    }
}
