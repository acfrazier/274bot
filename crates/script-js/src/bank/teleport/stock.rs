//! The stock step: withdraw the runes a spell needs before it is cast.

use super::*;

#[derive(Deserialize)]
pub struct StockArgs {
    name: String,
}

/// `BankTeleport.stock(name)` (`BankTeleport.ts:66-75`): withdraw what one cast still lacks, rune
/// by rune, ignoring each withdraw's result.
pub struct Stock {
    needs: Vec<Need>,
    next: usize,
    withdrawing: bool,
}

impl Stock {
    /// `no_content` is the refusal text when no content is selected.
    pub fn begin<H: Host>(
        args: StockArgs,
        host: &H,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, ()> {
        let pick = match with_spell(&args.name, data, |spell| spell.pick()) {
            Err(NoContent) => return Start::Refuse(no_content.into()),
            Ok(None) => return Start::Done(()),
            Ok(Some(pick)) => pick,
        };
        let stockable = host.observe(|scene| {
            policy::stock_possible(
                &pick,
                scene.magic(),
                quest_complete(scene),
                stock_pages(scene),
            )
        });
        match stockable {
            Err(MagicUnposted) => Start::Refuse(MAGIC_UNPOSTED.into()),
            Ok(false) => Start::Done(()),
            Ok(true) => Start::Run(Self {
                needs: pick.into_needs(),
                next: 0,
                withdrawing: false,
            }),
        }
    }

    pub fn step<H: Host, B: BankChild<H>>(&mut self, host: &mut H, bank: &mut B) -> Ticked<(), H> {
        loop {
            if self.withdrawing {
                match bank.step(host) {
                    Tick::Done(_) => self.withdrawing = false,
                    Tick::Wait => return Ok(Tick::Wait),
                    Tick::Call { hook, args } => return Ok(Tick::Call { hook, args }),
                    Tick::Fail(failure) => return Ok(Tick::Fail(failure)),
                }
            }
            let Some(need) = self.needs.get(self.next) else {
                return Ok(Tick::Done(()));
            };
            self.next += 1;
            let missing = i64::from(need.count())
                - host.observe(|scene| policy::count_named(scene.inv(), need.item()));
            if missing > 0 {
                match bank.start(
                    host,
                    BankSeatArgs::withdraw_delta(need.item().to_owned(), missing),
                ) {
                    Ok(()) => self.withdrawing = true,
                    Err(error) => return Ok(Tick::error(error)),
                }
            }
        }
    }
}
