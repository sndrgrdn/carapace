use super::{DISPLAY_FRAME, World, WorldConfig, io};
use crate::effect::{Effect, LinkCommand, LogLine, Reply};
use crate::event::{CommandId, CommandOrigin, Event, Input};
use crate::root::Wm;
use crate::timer::Tokens;
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct Driver {
    pub world: World,
    pub wm: Wm,
    pub effects: Vec<Effect>,
    pub replies: BTreeMap<CommandId, Vec<Reply>>,
    pub logs: Vec<LogLine>,
    pub exits: usize,
    commands: Tokens,
    link: io::SimLink,
}
impl Driver {
    pub fn new(config: WorldConfig) -> Self {
        Self {
            world: World::new(config),
            wm: Wm::new(),
            effects: Vec::new(),
            replies: BTreeMap::new(),
            logs: Vec::new(),
            exits: 0,
            commands: Tokens::new(),
            link: io::SimLink::Stopped,
        }
    }
    pub fn input(&mut self, event: Event) -> Vec<Effect> {
        self.step(Input { now: self.world.now, wall: self.world.wall, event })
    }
    pub fn step(&mut self, input: Input) -> Vec<Effect> {
        let effects = self.wm.step(input, &self.world);
        for effect in &effects {
            self.world.perform(effect);
            match effect {
                Effect::Reply { id, reply } => self.replies.entry(*id).or_default().push(reply.clone()),
                Effect::Log(line) => self.logs.push(line.clone()),
                Effect::Exit => self.exits += 1,
                Effect::DisplayLink(LinkCommand::Start) => self.link.start(),
                Effect::DisplayLink(LinkCommand::Stop | LinkCommand::Drop) => self.link = io::SimLink::Stopped,
                _ => {}
            }
        }
        self.effects.extend(effects.iter().cloned());
        effects
    }
    pub fn launch(&mut self) -> Vec<Effect> {
        let info = self.world.launch_info();
        self.input(Event::Launched(Box::new(info)))
    }
    pub fn command(&mut self, line: &str) -> CommandId {
        self.command_from(CommandOrigin::Socket, line)
    }
    pub fn command_from(&mut self, origin: CommandOrigin, line: &str) -> CommandId {
        let id = CommandId(self.commands.issue());
        self.input(Event::Command { id, origin, line: line.into() });
        id
    }
    pub fn deliver(&mut self) -> bool {
        let (now, next) = (self.world.now, self.world.outbox.iter().map(|p| p.due).min());
        if let Some(frame) = self.link.next_frame(now, next) {
            self.world.advance(frame.saturating_since(now));
            self.input(Event::DisplayFrame { timestamp: frame, duration: DISPLAY_FRAME });
            return true;
        }
        let Some(due) = next else { return false };
        if due > now {
            self.world.advance(due.saturating_since(now));
        }
        match self.world.deliver_next() {
            Some(input) => {
                self.step(input);
                true
            }
            None => !self.world.outbox.is_empty(),
        }
    }
    pub fn run(&mut self, limit: usize) -> usize {
        (0..limit).take_while(|_| self.deliver()).count()
    }
    pub fn reply(&self, id: CommandId) -> Option<&Reply> {
        match self.replies.get(&id).map(Vec::as_slice) {
            Some([r]) => Some(r),
            _ => None,
        }
    }
}
