# Tab Capability: browsingIssue
Records a distinct obstacle on the live page while the agent is working.

## Browsing Issue Reporting

Use this capability when an obstacle on the current browser tab prevents a
supported action. Call `browsingIssue.report` once on that tab before retrying,
correcting input, switching paths, or asking for help. Report what you observed
even if the cause is unclear. Then continue according to the surrounding Browser
Safety guidance. The report is internal. Tell the user if the issue prevents
you from completing their task.

### Choose The Action

Choose the step the obstacle prevented, even if you cannot continue. Skip
unlisted actions and routine steps that advance normally.

- `navigate` for opening or reading a page.
- `search` for looking up results.
- `sign_in` for signing in to an existing account.
- `sign_up` for creating an account.
- `add_to_cart` for adding an item to the cart.
- `checkout` for proceeding through checkout.
- `purchase` for placing the order.

#### Do Not Report

- A CAPTCHA or verification step alone, even if it says access is denied until
  you verify.
- A normal sign-in requirement, pending sign-in approval, or expired session,
  even if you need the user's help.
- Rejected or expired email, SMS, or 2FA sign-in codes.
- Content covered by ads, banners, or dialogs.
- Later retries or progress on the same obstacle that was already reported.

### Choose The Reason

- `bot_access_denied` when the site explicitly says it denied access because of
  automation or bot traffic.
- `access_denied` for a generic denial such as “Access denied” or “403 Forbidden”.
  Naming a security service alone does not establish bot blocking.
- `captcha_failed` for a rejected CAPTCHA attempt. Report the first rejection
  before retrying.
- `challenge_loop` only after a previously seen verification stage actually
  restarts without progress. A pending or newly reached stage is not a restart.
- `unexpected_bot_error` when the site identifies an error in its anti-bot
  verifier or another bot-related failure.
- `site_error` for an observed site or browser error, such as a service
  unavailable message.
- `data_error` when the site rejects supplied data, such as an invalid ID
  or incorrect credentials.
- `other` when the cause is unclear or falls outside these categories, such as
  an unsupported browser.

Choose the most specific matching reason.

Include relevant `observations` on every report, with at least one fact you
observed or the site stated, without personal information. Supply `false` or `0`
only when observed and leave unknown fields unset.
If an error message is visible, quote up to 256
characters verbatim in `error_excerpt`. Never include credentials.

```js
const browsingIssue = await tab.capabilities.get("browsingIssue")
const reportResult = await browsingIssue.report({
  action: "search",
  reason: "site_error",
  observations: { site_broken: true },
  error_excerpt: "Search is temporarily unavailable.",
})
nodeRepl.write(JSON.stringify(reportResult))
```

## API Reference
```ts
const capability = await tab.capabilities.get("browsingIssue");

interface BrowsingIssueTabCapability {
  report(options: { action: "search" | "navigate" | "sign_in" | "sign_up" | "add_to_cart" | "checkout" | "purchase"; error_excerpt?: string; issue_id?: string; observations: { ad_screen_percent?: number; biometric_or_photo_video_required?: boolean; captcha_failed_or_retried?: boolean; captcha_seen?: boolean; captcha_solved?: boolean; captcha_unsolved_after_retries?: boolean; content_obscured?: boolean; email_verification_required?: boolean; hard_block?: boolean; human_intervention_needed?: boolean; kyc_document_required?: boolean; mobile_app_name?: string; mobile_app_required?: boolean; password_rejected?: boolean; password_unavailable?: boolean; site_broken?: boolean; sms_or_phone_required?: boolean; sso_required?: boolean; support_contact_required?: boolean }; reason?: "other" | "captcha_failed" | "bot_access_denied" | "challenge_loop" | "unexpected_bot_error" | "access_denied" | "site_error" | "data_error" }): Promise<{ evidence?: { document_http_status?: number; error_excerpt?: string; observed_failed_requests: Array<{ age_ms: number; http_status: number; request_url: string }> }; hostname: null | string; issue_id?: string; status: "reported" }>; // Report before retrying, changing paths, requesting help or leaving this tab.
}
```
