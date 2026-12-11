// What each platform usually does with someone else's music and footage, for the moment a person
// decides to upload (backend/publish.mjs reads this; nothing here runs while editing). Plain data:
// edit a line when a platform changes. Each fact is said as "usually", never as legal advice.
//
//   song, footage  what usually happens to a video with a commercial song or with others' footage
//   library        the platform's own music, and who gets it
//   limits         length and shape that matter for the edit
//   credit         where the credits text goes (a habit, not a platform rule: never confirmed)
//   confirmed      {field: url}: the fact is written from that page on the platform's own site
//   reported       {field: url}: a second-hand source (news site, or a platform page that a search
//                  result quoted but could not be read directly); a clue, not a confirmation
//   (checked 2026-11-22. A field in neither list is from general knowledge: unverified.)
//
// `shape` is the frame the platform is made for: "portrait" (9:16), "landscape" (16:9) or "any".

const YOUTUBE_CLAIMS = "https://support.google.com/youtube/answer/6013276";
const META_MATCHING = "https://transparency.meta.com/data/intellectual-property/protecting-intellectual-property-rights/";
const INSTAGRAM_MUSIC = "https://help.instagram.com/iphone-app/329208821595430";
const INSTAGRAM_REELS = "https://help.instagram.com/1038071743007909";
const SNAP_MUSIC = "https://www.snap.com/music-guidelines";
const SNAP_SPOTLIGHT = "https://creators.snapchat.com/learn-shine-in-the-spotlight-how-to-submit-to-spotlight";
const SNAP_TERMS = "https://www.snap.com/terms/spotlight-terms";
const X_COPYRIGHT = "https://help.x.com/en/rules-and-policies/copyright-policy";
const X_VIDEOS = "https://help.x.com/en/using-x/premium-longer-videos";
const VIMEO_PRIVATE = "https://help.vimeo.com/hc/en-us/articles/14798997442961-Why-was-my-video-set-to-private";
const TWITCH_CLIPS = "https://dev.twitch.tv/docs/api/clips/";
const TWITCH_COPYRIGHT = "https://twitch.tv/creatorcamp/paths/getting-started-on-twitch/copyrights-and-your-channel";

export const PLATFORMS = Object.freeze([
  {
    id: "youtube", name: "YouTube", match: /\byoutube\b|\byt\b|\blong[- ]?form\b/i, shape: "landscape",
    song: "a commercial song usually gets a Content ID claim: the video usually stays up with ads (the owner may share the money), or is blocked, sometimes only in some countries",
    footage: "official studio or network footage usually gets a Content ID claim too; a long stretch of it is the most likely to be blocked",
    library: "the YouTube Audio Library is free to use; some tracks need a credit line",
    limits: "long video: any length, 16:9 best",
    credit: "the description",
    confirmed: { song: YOUTUBE_CLAIMS, footage: YOUTUBE_CLAIMS },
    reported: {},
  },
  {
    id: "shorts", name: "YouTube Shorts", match: /\bshorts?\b/i, shape: "portrait",
    song: "a commercial song usually gets a Content ID claim, and a claimed Short of 1 to 3 minutes is blocked while the claim is active",
    footage: "official footage usually gets a Content ID claim; on a Short that usually means it is blocked",
    library: "Shorts can use the YouTube Audio Library and the songs in the Shorts sound picker (post with the picker's song instead of your own copy)",
    limits: "up to 3 minutes, square or vertical (9:16); wider is treated as a long video",
    credit: "the description",
    confirmed: { song: YOUTUBE_CLAIMS, limits: "https://support.google.com/youtube/answer/15424877" },
    reported: {},
  },
  {
    id: "tiktok", name: "TikTok", match: /\btik[- ]?tok\b/i, shape: "portrait",
    song: "a commercial song in the file is usually muted or the video removed; post with a song from TikTok's own sound library instead",
    footage: "others' footage is usually left up unless the owner reports it; a report usually takes it down",
    library: "TikTok's general music library is usually for personal accounts only; a business account usually gets the Commercial Music Library (tracks cleared for brands)",
    limits: "vertical 9:16 is the shape it is made for; the length limit depends on the account and changes, so check the uploader (guides say 10 minutes is common)",
    credit: "the caption",
    confirmed: { library: "https://ads.tiktok.com/business/en-US/blog/audio-library-royalty-free-music" },
    reported: { song: "https://www.socialmediatoday.com/news/tiktok-changes-rules-on-music-usage-by-businesses/577734/", limits: "https://metricool.com/tiktok-video-length/" },
  },
  {
    id: "instagram", name: "Instagram", match: /\binsta(?:gram)?\b|\breels?\b|\big\b/i, shape: "portrait",
    song: "Meta usually matches the video to what owners uploaded; the owner then usually picks one: block it (only you can see it), claim its ad earnings, or just watch it",
    footage: "the same match covers footage: the owner usually picks to block it, claim its ad earnings, or watch it",
    library: "Instagram's own music library is usually not open to business accounts or to every kind of post; business accounts usually use Meta's Sound Collection",
    limits: "Reels take any shape from 1.91:1 to 9:16 (vertical 9:16 fills the screen), at least 720 px wide; the length limit changes, so check the app",
    credit: "the caption",
    confirmed: { song: META_MATCHING, footage: META_MATCHING, library: INSTAGRAM_MUSIC, limits: INSTAGRAM_REELS },
    reported: {},
  },
  {
    id: "facebook", name: "Facebook", match: /\bfacebook\b|\bfb\b/i, shape: "any",
    song: "Meta usually matches the video to what owners uploaded; the owner then usually picks one: block it (only you can see it), claim its ad earnings, or just watch it",
    footage: "the same match covers footage: the owner usually picks to block it, claim its ad earnings, or watch it",
    library: "Meta's Sound Collection; the music in Facebook's own picker is usually limited on business pages",
    limits: "Reels vertical 9:16; feed video any shape; the Reels length limit has changed (older guides say 90 seconds), so check the app",
    credit: "the post text",
    confirmed: { song: META_MATCHING, footage: META_MATCHING },
    reported: { limits: "https://socialbee.com/blog/how-long-can-a-facebook-reel-be/" },
  },
  {
    id: "x", name: "X", match: /\btwitter\b|\bx\.com\b|\b(?:on|to|for) x\b|^\s*x\s*$/i, shape: "any",
    song: "X usually acts on a copyright complaint from the owner: it may remove the post or restrict access to the media, and you can send a counter-notice to ask for it back",
    footage: "the same: X usually acts on a complaint from the owner, by removing the post or restricting the media",
    library: "no music library of its own",
    limits: "a free account's video is up to 140 seconds (2 min 20 s); a Premium account's is much longer (up to 4 hours on the web and iOS)",
    credit: "the post text",
    confirmed: { song: X_COPYRIGHT, footage: X_COPYRIGHT, limits: X_VIDEOS },
    reported: {},
  },
  {
    id: "snapchat", name: "Snapchat Spotlight", match: /\bsnap(?:chat)?\b|\bspotlight\b/i, shape: "portrait",
    song: "a commercial song that did not come from Snapchat's own Sounds may be muted, removed or deleted; repeat cases may lose the account",
    footage: "the Spotlight terms leave it to you to have what you need for others' footage; Snap may stop showing a Snap in Spotlight",
    library: "Snapchat's own Sounds: song clips you add in the Snapchat camera",
    limits: "vertical video with sound; Snapchat's page names no length (older reports say 60 seconds, so stay under that)",
    credit: "the description",
    confirmed: { song: SNAP_MUSIC, footage: SNAP_TERMS, library: SNAP_SPOTLIGHT, limits: SNAP_SPOTLIGHT },
    reported: { limits: "https://techcrunch.com/2020/11/23/snapchat-launches-a-tiktok-like-feed-called-spotlight-kick-started-by-paying-creators" },
  },
  {
    id: "twitch", name: "Twitch clips", match: /\btwitch\b/i, shape: "landscape",
    song: "a clip with a commercial song is usually deleted automatically; a stream recording (VOD) is usually muted for that part, which is not a strike, but the owner can still file a takedown that can lead to one",
    footage: "others' footage usually stays up until the owner reports it",
    library: "Soundtrack by Twitch (music that is safe on a stream, not for uploads elsewhere)",
    limits: "clips are 5 to 60 seconds long; the clip editor can make a vertical copy for TikTok or Shorts (news reports)",
    credit: "the clip title",
    confirmed: { limits: TWITCH_CLIPS },
    reported: { song: TWITCH_COPYRIGHT, library: TWITCH_COPYRIGHT, limits: "https://techcrunch.com/2023/05/11/twitch-clip-editor-edit-vertical-video-tiktok-reels" },
  },
  {
    id: "vimeo", name: "Vimeo", match: /\bvimeo\b/i, shape: "landscape",
    song: "Vimeo's automatic check usually sets a matched video to private (only you can see it) until you replace the video, swap the matched part, delete its audio, delete it, or appeal",
    footage: "the same automatic check covers footage; the owner can also send a takedown notice",
    library: "Vimeo's editing tools offer royalty-free music to swap in for a matched song",
    limits: "length and shape depend on your plan; check Vimeo",
    credit: "the description",
    confirmed: { song: VIMEO_PRIVATE, footage: VIMEO_PRIVATE, library: VIMEO_PRIVATE },
    reported: {},
  },
]);

export const FACT_FIELDS = Object.freeze(["song", "footage", "library", "limits"]);

/** The fields of a platform's facts that are not written from its own pages. */
export const unconfirmedFields = (platform) => FACT_FIELDS.filter((field) => !platform.confirmed[field]);

/** The platform's own pages behind its confirmed facts, then the second-hand ones, no repeats. */
export function platformPages(platform) {
  return { own: [...new Set(Object.values(platform.confirmed))], secondHand: [...new Set(Object.values(platform.reported))].filter((url) => !Object.values(platform.confirmed).includes(url)) };
}

// The three most common, said in one line each when the person has not named a place.
export const COMMON_PLATFORMS = Object.freeze(["youtube", "tiktok", "instagram"]);

/** The platforms a person's words name ("youtube", "a tiktok and reels"), in the table's order. */
export function platformsNamed(words) {
  const text = String(words ?? "");
  if (!text.trim()) return [];
  const found = PLATFORMS.filter((platform) => platform.match.test(text));
  // "youtube shorts" names Shorts, not long video as well; plain "shorts" alone is Shorts too.
  if (found.some((platform) => platform.id === "shorts") && /shorts/i.test(text)) return found.filter((platform) => platform.id !== "youtube" || !/youtube\s+shorts?/i.test(text));
  return found;
}

export const platformById = (id) => PLATFORMS.find((platform) => platform.id === id) ?? null;
