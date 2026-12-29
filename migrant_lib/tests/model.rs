//! Random sequences of runs on an in-memory database: `plan` says what `apply`
//! does, `plan_after` what a second run would, and the statuses match the tables
//! that exist. Each seed is one sequence, so a failure names the seed that
//! reproduces it.
#![cfg(feature = "sqlite")]

use std::collections::BTreeSet;

use migrant_lib::{Config, Direction, EmbeddedMigration, Migratable, Migrator, Report, Settings};

const VERSIONED: usize = 6;
const REPEATABLE: usize = 2;

/// xorshift, for sequences that are the same everywhere
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

struct Model {
    random: Random,
    base: Config,
    /// Which versioned migrations are in the set
    available: [bool; VERSIONED],
    /// Version of each repeatable migration's SQL
    seeds: [usize; REPEATABLE],
    log: Vec<String>,
    /// Migrations applied, and reverted
    done: [usize; 2],
}

fn versioned(i: usize) -> String {
    format!("m{i}")
}

impl Model {
    fn new(seed: u64) -> Self {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let mut random = Random(seed * 2_654_435_761 + 1);
        let available = std::array::from_fn(|_| random.one_in(2));
        Model {
            random,
            base: Config::with_settings(settings),
            available,
            seeds: [0; REPEATABLE],
            done: [0; 2],
            log: vec![format!("seed {seed}: {available:?}")],
        }
    }

    fn config(&self) -> Config {
        let versioned = (0..VERSIONED).filter(|&i| self.available[i]).map(|i| {
            EmbeddedMigration::with_tag(&versioned(i))
                .up(format!("create table m{i} (x integer);"))
                .down(format!("drop table m{i};"))
                .boxed()
        });
        let repeatable = self.seeds.iter().enumerate().map(|(i, version)| {
            EmbeddedMigration::with_tag(&format!("r{i}"))
                .repeatable()
                .up(format!("select {version};"))
                .boxed()
        });
        let migrations: Vec<Box<dyn Migratable>> = versioned.chain(repeatable).collect();
        self.base.clone().use_migrations(migrations).unwrap()
    }

    fn change_the_set(&mut self) {
        if self.random.one_in(3) {
            let i = self.random.below(REPEATABLE);
            self.seeds[i] += 1;
            self.log.push(format!("edit r{i}"));
        } else {
            let i = self.random.below(VERSIONED);
            self.available[i] = !self.available[i];
            self.log.push(format!("toggle m{i}"));
        }
    }

    fn migrator(&mut self, config: &Config) -> Migrator {
        let mut migrator = Migrator::with_config(config);
        let mut log = String::from("run");
        if self.random.one_in(2) {
            migrator = migrator.direction(Direction::Down);
            log.push_str(" down");
        }
        match self.random.below(4) {
            0 => migrator = migrator.all(),
            1 => {
                let n = self.random.below(4);
                migrator = migrator.step(n);
                log.push_str(&format!(" step {n}"));
            }
            _ => {}
        }
        if self.random.one_in(4) {
            let tag = versioned(self.random.below(VERSIONED));
            log.push_str(&format!(" to {tag}"));
            migrator = migrator.target(tag);
        }
        if self.random.one_in(5) {
            let tags = [
                versioned(self.random.below(VERSIONED)),
                versioned(self.random.below(VERSIONED)),
                format!("r{}", self.random.below(REPEATABLE)),
            ];
            log.push_str(&format!(" only {tags:?}"));
            migrator = migrator.only(tags);
        }
        let (order, unknown, rerun) = (
            self.random.one_in(2),
            self.random.one_in(2),
            self.random.one_in(6),
        );
        log.push_str(&format!(" order={order} unknown={unknown} rerun={rerun}"));
        self.log.push(log);
        migrator
            .allow_out_of_order(order)
            .allow_unknown_tags(unknown)
            .rerun_repeatable(rerun)
    }

    fn tables(&self) -> BTreeSet<String> {
        self.base
            .with_sqlite_connection(|conn| {
                let mut stmt =
                    conn.prepare("select name from sqlite_master where name like 'm_'")?;
                let names = stmt.query_map([], |row| row.get(0))?;
                Ok(names.collect::<Result<_, _>>()?)
            })
            .unwrap()
    }

    fn step(&mut self) {
        if self.random.one_in(3) {
            self.change_the_set();
        }
        let config = self.config();
        let migrator = self.migrator(&config);
        let before = self.tables();
        let plan = migrator.plan();
        let next = self.migrator(&config);
        let next_plan = plan.as_ref().ok().map(|plan| next.plan_after(plan));
        assert_eq!(
            self.tables(),
            before,
            "a plan changes nothing: {:#?}",
            self.log
        );
        let run = migrator.apply();
        let context = || format!("{:#?}\nplan: {plan:?}\nrun: {run:?}", self.log);
        match (&plan, &run) {
            (Ok(plan), Ok(run)) => {
                self.done[usize::from(run.direction() == Direction::Down)] += run.len();
                assert_eq!(plan.tags(), run.tags(), "{}", context());
                assert_eq!(
                    plan.repeatable_tags(),
                    run.repeatable_tags(),
                    "{}",
                    context()
                );
            }
            (Err(plan), Err(run)) => {
                assert_eq!(plan.to_string(), run.to_string(), "{}", context());
            }
            _ => panic!("the plan and the run differ: {}", context()),
        }
        if let Some(planned) = next_plan {
            let tags = |plan: migrant_lib::Result<Report>| {
                plan.map(|plan| plan.tags().to_vec())
                    .map_err(|e| e.to_string())
            };
            assert_eq!(tags(planned), tags(next.plan()), "{}", context());
        }

        let statuses = config.migration_statuses().unwrap();
        let applied: BTreeSet<String> = statuses
            .iter()
            .filter(|s| s.applied() && !s.repeatable())
            .map(|s| s.tag().to_owned())
            .collect();
        assert_eq!(applied, self.tables(), "{}", context());
        let strict = Migrator::with_config(&config).plan();
        assert_eq!(
            config.check().map_err(|e| e.to_string()),
            strict.as_ref().map(|_| ()).map_err(ToString::to_string),
            "{}",
            context()
        );
        if let Ok(strict) = strict {
            assert_eq!(config.pending_migrations().unwrap(), strict.tags());
        }
    }
}

#[test]
fn plans_runs_and_statuses_agree() {
    let mut done = [0; 2];
    for seed in 0..100 {
        let mut model = Model::new(seed);
        for _ in 0..25 {
            model.step();
        }
        done = [done[0] + model.done[0], done[1] + model.done[1]];
    }
    assert!(done.iter().all(|&n| n > 500), "too little ran: {done:?}");
}
