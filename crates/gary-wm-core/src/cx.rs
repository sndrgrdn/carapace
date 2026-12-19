use crate::ports::Observe;
use crate::time::{Instant, WallTime};
use crate::timer::Tokens;
use gary_wm_config::Config;
pub struct Cx<'a> {
    pub now: Instant,
    pub wall: WallTime,
    pub os: &'a dyn Observe,
    pub config: &'a Config,
    pub tokens: &'a mut Tokens,
}
