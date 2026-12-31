use anyhow::Result;

pub(crate) fn enabled() -> Result<bool> {
    Ok(super::load_balance_settings()?.pitcher_roles)
}

pub(crate) fn enable(enabled: bool) -> Result<()> {
    let mut settings = super::load_balance_settings()?;
    settings.pitcher_roles = enabled;
    super::save_balance_settings(&settings)
}
