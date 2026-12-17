//! A submit may replace the input with a status or repaint the input in
//! stages. Two independent reads can shorten the wait. Neither read becomes
//! a planner observation, an input receipt, or evidence of goal completion.
use super::*;

const CAP: Duration = Duration::from_millis(1800);
const QUIET: Duration = Duration::from_millis(180);

enum Feedback {
    Status(String),
    Paint(Vec<u32>),
}

impl Feedback {
    fn sample(
        ctx: &AgentCtx,
        screen: &Screen,
        baseline: &str,
        correction: &correction::State,
    ) -> Option<Self> {
        // A status elsewhere on the page cannot certify a partially
        // animated row. Require complete local paint while cells remain.
        if visible(&screen.snap).any(|e| glyph(e).is_some())
            || !proof::runs(&screen.results).is_empty()
        {
            return correction.painted(ctx, screen).map(Self::Paint);
        }
        (!screen.results.is_empty() && screen.results != baseline)
            .then(|| Self::Status(screen.results.clone()))
    }

    fn stable(&self, next: &Self, baseline: &str, input: &str) -> bool {
        match (self, next) {
            (Self::Status(a), Self::Status(b)) => proof::stable_status(baseline, a, b, input),
            (Self::Paint(a), Self::Paint(b)) => a == b,
            _ => false,
        }
    }
}

pub(super) async fn wait(
    ctx: &AgentCtx,
    submission: &observation::Observation<'_>,
    before: &WindowSnapshot,
    page: &WebRequest,
    input: &str,
    correction: &correction::State,
) -> Result<(), StepOutcome> {
    let end = Instant::now() + CAP;
    let mut win = before.info.clone();
    let mut time = before.t_ns;
    // Compare with the final received key, so merely typing the sequence
    // cannot make a pre-existing caption count as a result of submission.
    let secrets = ctx.typed_secrets();
    let layout = layout::with_fills(before, None, &secrets, &mut Default::default());
    let baseline = proof::results(before, &layout, &secrets);
    let mut previous: Option<Feedback> = None;
    for delay in [130, 240, 400, 540, 600] {
        let pause = if previous.is_some() {
            QUIET
        } else {
            Duration::from_millis(delay)
        };
        if Instant::now() + pause >= end {
            break;
        }
        interruptible(ctx, sleep(pause)).await?;
        if !secrets.is_empty() || !ctx.typed_secrets().is_empty() {
            break;
        }
        let read = submission.read_only(Screen::read(ctx, &mut win, page));
        let Ok(result) = tokio::time::timeout_at(end, read).await else {
            break;
        };
        let Some(Ok(next)) = result? else {
            break;
        };
        if next.page != *page || next.close.is_some() || next.snap.t_ns <= time {
            break;
        }
        time = next.snap.t_ns;
        let sample = Feedback::sample(ctx, &next, &baseline, correction);
        if let (Some(a), Some(b)) = (&previous, &sample)
            && a.stable(b, &baseline, input)
        {
            return Ok(());
        }
        previous = sample;
    }
    // Unknown, moving or interrupted feedback retains the original bound,
    // including the time spent waiting for slow snapshots.
    interruptible(ctx, tokio::time::sleep_until(end)).await
}
