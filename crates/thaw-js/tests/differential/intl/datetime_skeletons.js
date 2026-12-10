const d = new Date(Date.UTC(2026, 0, 1, 13, 5, 9));
const skeletons = {
  EHm: { weekday: 'short', hour: 'numeric', minute: '2-digit', hour12: false },
  Ehm: { weekday: 'short', hour: 'numeric', minute: '2-digit', hour12: true },
  yMMMd: { year: 'numeric', month: 'short', day: 'numeric' },
  hm: { hour: 'numeric', minute: '2-digit', hour12: true },
  Hms: { hour: 'numeric', minute: '2-digit', second: '2-digit', hour12: false },
  yMMMMEEEEd: { year: 'numeric', month: 'long', weekday: 'long', day: 'numeric' },
  MMMd: { month: 'short', day: 'numeric' },
  MMMMEdhm: { weekday: 'short', month: 'long', day: 'numeric', hour: 'numeric', minute: '2-digit' },
};
for (const locale of ['en-US', 'en-GB', 'de', 'fr', 'es', 'ja', 'ru', 'ar', 'zh-CN', 'hi']) {
  for (const [name, options] of Object.entries(skeletons)) {
    console.log(locale, name, new Intl.DateTimeFormat(locale, { ...options, timeZone: 'UTC' }).format(d));
  }
}
