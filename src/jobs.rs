use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    pub pgid: libc::pid_t,
    pub pids: Vec<libc::pid_t>,
    pub cmdline: String,
    pub status: JobStatus,
}

/// Tracks background (`&`) and stopped (`Ctrl+Z`) process groups for `jobs`, `fg`, and `bg`.
#[derive(Debug, Default)]
pub struct JobTable {
    jobs: Vec<Job>,
    next_id: usize,
}

impl JobTable {
    pub fn new() -> Self {
        Self {
            jobs: Vec::new(),
            next_id: 1,
        }
    }

    pub fn active_count(&self) -> usize {
        self.jobs.len()
    }

    pub fn list(&self) -> &[Job] {
        &self.jobs
    }

    pub fn add(
        &mut self,
        pgid: libc::pid_t,
        pids: Vec<libc::pid_t>,
        cmdline: String,
        status: JobStatus,
    ) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.jobs.push(Job {
            id,
            pgid,
            pids,
            cmdline,
            status,
        });
        id
    }

    /// Resolves a job spec (`None` -> most recent job, `"%1"` or `"1"` -> job ID 1).
    pub fn find_index(&self, spec: Option<&str>) -> Option<usize> {
        if self.jobs.is_empty() {
            return None;
        }
        let Some(raw) = spec else {
            return Some(self.jobs.len() - 1);
        };
        let cleaned = raw.strip_prefix('%').unwrap_or(raw);
        let id: usize = cleaned.parse().ok()?;
        self.jobs.iter().position(|j| j.id == id)
    }

    pub fn get_mut(&mut self, idx: usize) -> Option<&mut Job> {
        self.jobs.get_mut(idx)
    }

    pub fn remove(&mut self, idx: usize) -> Job {
        let job = self.jobs.remove(idx);
        if self.jobs.is_empty() {
            self.next_id = 1;
        }
        job
    }

    /// Polls all child processes non-blockingly (`WNOHANG | WUNTRACED | WCONTINUED`),
    /// updating job states and returning completion notices for finished background jobs.
    pub fn reap_nonblocking(&mut self) -> Vec<String> {
        let mut notices = Vec::new();
        loop {
            let mut raw = 0;
            // SAFETY: non-blocking waitpid on any child process.
            let pid = unsafe {
                libc::waitpid(
                    -1,
                    &mut raw,
                    libc::WNOHANG | libc::WUNTRACED | libc::WCONTINUED,
                )
            };
            if pid <= 0 {
                break;
            }

            let Some(job_idx) = self.jobs.iter().position(|j| j.pids.contains(&pid)) else {
                continue;
            };

            if libc::WIFEXITED(raw) || libc::WIFSIGNALED(raw) {
                self.jobs[job_idx].pids.retain(|&p| p != pid);
                if self.jobs[job_idx].pids.is_empty() {
                    let done = self.remove(job_idx);
                    notices.push(format!("[{}]  Done\t\t{}", done.id, done.cmdline));
                }
            } else if libc::WIFSTOPPED(raw) {
                self.jobs[job_idx].status = JobStatus::Stopped;
            } else if libc::WIFCONTINUED(raw) {
                self.jobs[job_idx].status = JobStatus::Running;
            }
        }
        notices
    }

    /// Reaps any stray non-job children without blocking.
    pub fn reap_stray() {
        loop {
            let mut raw = 0;
            let pid = unsafe { libc::waitpid(-1, &mut raw, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
        }
    }

    /// Sends `SIGCONT` to a job's process group.
    pub fn continue_job(&mut self, idx: usize) -> io::Result<()> {
        let pgid = self.jobs[idx].pgid;
        let rc = unsafe { libc::kill(-pgid, libc::SIGCONT) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        self.jobs[idx].status = JobStatus::Running;
        Ok(())
    }
}
