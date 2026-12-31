//! Activity belongs to a PTY, independent of the tab or window displaying it.
//! Use only boundaries from the shell and what a program says about itself. A
//! running process or a changing title says nothing about the success of a job.
use alacritty_terminal::term::{CommandStatus, State};

/// Ordered so a split tab can show the most important mark among its panes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    #[default]
    Quiet,
    Running,
    Ready,
    Failed,
    /// A program cannot continue without the user.
    Waiting,
}

impl Mark {
    pub fn is_alert(self) -> bool {
        matches!(self, Self::Ready | Self::Failed | Self::Waiting)
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Activity {
    latest: CommandStatus,
    seen: u64,
    bell: bool,
    /// While a program reports its own state, the shell only knows that it runs.
    program: Option<State>,
    /// The user has not looked since the program finished.
    news: bool,
}

impl Activity {
    pub(crate) fn completion(&self) -> (u64, Option<i32>) {
        (self.latest.finished, self.latest.exit_code)
    }
    pub fn mark(&self) -> Mark {
        match self.program {
            None => {}
            Some(State::Blocked) => return Mark::Waiting,
            Some(State::Error) if self.news => return Mark::Failed,
            Some(State::Done) if self.news => return Mark::Ready,
            Some(State::Working) => return Mark::Running,
            Some(_) if self.bell => return Mark::Ready,
            Some(_) => return Mark::Quiet,
        }
        let s = self.latest;
        if !s.running
            && s.finished > self.seen
            && s.finished == s.started
            && let Some(code) = s.exit_code
        {
            return if code == 0 { Mark::Ready } else { Mark::Failed };
        }
        if self.bell {
            Mark::Ready
        } else if s.running {
            Mark::Running
        } else {
            Mark::Quiet
        }
    }

    /// The start and end can both arrive between two screen updates.
    pub fn observe(&mut self, status: CommandStatus, focused: bool) -> bool {
        let before = self.mark();
        self.latest = status;
        if focused {
            self.seen = status.finished;
        }
        before != self.mark()
    }

    /// What the program itself says, or `None` once it has ended.
    pub fn report(&mut self, program: Option<State>, focused: bool) {
        if self.program != program {
            self.program = program;
            self.news = !focused;
        }
    }

    pub fn acknowledge(&mut self) {
        self.seen = self.latest.finished;
        self.bell = false;
        self.news = false;
    }

    pub fn ring(&mut self) -> bool {
        let before = self.mark();
        self.bell = true;
        self.mark() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(n: u64, code: Option<i32>) -> CommandStatus {
        CommandStatus {
            started: n,
            finished: n,
            exit_code: code,
            running: false,
        }
    }

    #[test]
    fn no_guessing_and_acknowledging_is_per_command() {
        let mut activity = Activity::default();
        assert!(!activity.observe(done(0, Some(1)), false));
        assert!(!activity.observe(done(1, None), false));
        assert!(activity.observe(done(3, Some(0)), false));
        assert_eq!(activity.mark(), Mark::Ready);
        activity.acknowledge();
        assert!(!activity.observe(done(3, Some(0)), false));
        assert_eq!(activity.mark(), Mark::Quiet);
        assert!(activity.observe(done(4, Some(1)), false));
        assert_eq!(activity.mark(), Mark::Failed);
        assert!(!activity.ring());
        assert_eq!(activity.mark(), Mark::Failed);
        activity.acknowledge();
        assert_eq!(activity.mark(), Mark::Quiet);
    }

    #[test]
    fn focused_jobs_and_terminal_reset_do_not_leave_stale_results() {
        let mut activity = Activity::default();
        let mut status = done(1, Some(7));
        assert!(!activity.observe(status, true));
        assert!(!activity.observe(status, false));
        status.started += 1;
        status.running = true;
        assert!(activity.observe(status, false));
        assert_eq!(activity.mark(), Mark::Running);
        activity.acknowledge();
        assert_eq!(activity.mark(), Mark::Running);
        status.running = false;
        assert!(activity.observe(status, false));
        assert_eq!(activity.mark(), Mark::Quiet);
    }

    #[test]
    fn a_bell_can_bring_attention_to_an_ordinary_shell() {
        let mut activity = Activity::default();
        assert!(activity.ring());
        assert!(!activity.ring());
        assert_eq!(activity.mark(), Mark::Ready);
        activity.acknowledge();
        assert_eq!(activity.mark(), Mark::Quiet);
        assert!(Mark::Failed > Mark::Ready && Mark::Ready > Mark::Running);
    }

    #[test]
    fn a_program_knows_more_than_the_shell_that_runs_it() {
        let mut activity = Activity::default();
        activity.observe(
            CommandStatus {
                started: 1,
                running: true,
                ..CommandStatus::default()
            },
            false,
        );
        assert_eq!(activity.mark(), Mark::Running);
        for (state, unseen, seen) in [
            (State::Idle, Mark::Quiet, Mark::Quiet),
            (State::Working, Mark::Running, Mark::Running),
            (State::Done, Mark::Ready, Mark::Quiet),
            (State::Error, Mark::Failed, Mark::Quiet),
            // Looking at a question does not answer it.
            (State::Blocked, Mark::Waiting, Mark::Waiting),
        ] {
            activity.report(Some(state), false);
            assert_eq!(activity.mark(), unseen);
            activity.acknowledge();
            assert_eq!(activity.mark(), seen);
            activity.report(None, true);
            activity.report(Some(state), true);
            assert_eq!(activity.mark(), seen);
        }
        activity.report(None, true);
        activity.observe(done(1, Some(0)), true);
        assert_eq!(activity.mark(), Mark::Quiet);
    }
}
