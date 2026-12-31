//! Waiting for something new, as `docs/relay.md` says it.

use crate::{Failure, Https, link::WAIT};
use agora_contract::relay::{Code, Ready, Refusal, Wait, read};
use std::{
    collections::BTreeSet,
    thread::sleep,
    time::{Duration, Instant},
};

/// Between two attempts, doubled after each one that gave nothing.
const FIRST: Duration = Duration::from_secs(1);
const MOST: Duration = Duration::from_secs(60);
/// A relay that has nothing to say holds the request. One that is about to stop answers at
/// once.
const HELD: Duration = Duration::from_secs(1);
/// A request that lasted that long reached the relay, unless the settings give longer to
/// connect.
const REACHED: Duration = Duration::from_secs(20);

impl Https {
    /// Waits until a log ends elsewhere than `wait` says, or can no longer be read.
    ///
    /// It asks again until then, more and more rarely while the relay does not answer. After
    /// `until`, it returns with the last answer or the last failure. A request under way is not
    /// cut: that adds, at most, the `connect` and `transfer` of `Settings` twice, its `answer`
    /// and its `wait`. A final refusal and an answer that is not one of the relay return at once.
    pub fn wait(&self, wait: &Wait, until: Instant) -> Result<Ready, Failure> {
        let mut misses = 0;
        // A log that this server shows lower is asked from where the server is: it then holds
        // the request, and the news of the other logs come at once.
        let mut shown = wait.clone();
        // Those that came back to where the client is: only one of the servers lags.
        let mut back = BTreeSet::new();
        loop {
            let asked = Instant::now();
            let mut result = self.wait_once(&shown);
            let lasted = asked.elapsed();
            let mut news = false;
            if let Ok(ready) = &mut result {
                news = is_news(ready, wait);
                for (log, last) in &ready.logs {
                    if *last == wait.after[log] {
                        back.insert(log.clone());
                    }
                    if !back.contains(log) || *last >= wait.after[log] {
                        shown.after.insert(log.clone(), *last);
                    }
                }
                // Every log that ends elsewhere than the client says, the lower ones too.
                let elsewhere = shown.after.iter().filter(|(log, n)| **n != wait.after[*log]);
                ready.logs = elsewhere.map(|(log, n)| (log.clone(), *n)).collect();
            }
            let again = match &result {
                _ if news => return result,
                Ok(_) => true,
                Err(Failure::Network(_) | Failure::Tls(_) | Failure::Paused(_)) => true,
                Err(Failure::Refused(r)) => {
                    matches!(r.error_code, Code::Draining | Code::RateExceeded)
                }
                Err(_) => false,
            };
            if !again {
                return result;
            }
            let held = result.is_ok() && lasted >= HELD;
            if held || lasted >= REACHED {
                misses = 0;
            }
            if !held {
                // A relay that answers is there: its news do not wait for a minute, even after the
                // first failure that follows.
                if result.is_ok() {
                    misses = misses.min(2);
                }
                sleep(spread(misses).min(until.saturating_duration_since(Instant::now())));
                misses += 1;
            }
            if Instant::now() >= until {
                return result;
            }
        }
    }

    fn wait_once(&self, wait: &Wait) -> Result<Ready, Failure> {
        let body = serde_json::to_vec(wait).expect("a wait is JSON");
        let (status, bytes) = self.send("POST", WAIT, Some(&body))?;
        if status != 200 {
            return Err(match read::<Refusal>(&bytes) {
                Ok(refusal) if refusal.error_code.status() == status => {
                    Failure::Refused(Box::new(refusal))
                }
                _ if status >= 500 || status == 429 => {
                    Failure::Network(format!("the server answers {status}"))
                }
                _ => Failure::Foreign("it is neither a wait nor a refusal"),
            });
        }
        let ready: Ready = read(&bytes).map_err(|_| Failure::Foreign("it is not a wait"))?;
        let moved =
            ready.logs.iter().all(|(log, last)| wait.after.get(log).is_some_and(|n| n != last));
        if moved && ready.unavailable.iter().all(|log| wait.after.contains_key(log)) {
            Ok(ready)
        } else {
            Err(Failure::Foreign("it names a log that did not move, or that nobody asked for"))
        }
    }
}

fn is_news(ready: &Ready, wait: &Wait) -> bool {
    !ready.unavailable.is_empty() || ready.logs.iter().any(|(log, last)| *last > wait.after[log])
}

/// Between half of the delay and all of it: devices cut off together come back apart.
fn spread(misses: u32) -> Duration {
    let delay = FIRST.saturating_mul(1 << misses.min(6)).min(MOST);
    let mut dice = [0; 4];
    aws_lc_rs::rand::fill(&mut dice).expect("AWS-LC gives random bytes");
    let share = f64::from(u32::from_ne_bytes(dice)) / f64::from(u32::MAX);
    delay.mul_f64(0.5 + share / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_to_a_ceiling_and_differ() {
        for (misses, most) in [(0, 1), (1, 2), (3, 8), (6, 60), (u32::MAX, 60)] {
            let most = Duration::from_secs(most);
            let all: Vec<_> = (0..64).map(|_| spread(misses)).collect();
            assert!(all.iter().all(|d| (most / 2..=most).contains(d)), "{misses}: {all:?}");
            assert!(all.iter().any(|d| *d != all[0]), "no chance in it");
        }
    }
}
