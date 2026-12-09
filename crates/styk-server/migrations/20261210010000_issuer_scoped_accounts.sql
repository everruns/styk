-- Accounts are keyed by issuer and subject, `{issuer}#{sub}`, so one Styk can
-- change sign-in provider without two providers' subjects colliding
-- (styk_core::oidc::account_key). Every account so far signed in through
-- id.everruns.com.
UPDATE users SET idp_sub = 'https://id.everruns.com#' || idp_sub WHERE instr(idp_sub, '#') = 0;
