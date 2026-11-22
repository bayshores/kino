// What each platform usually does with someone else's music and footage, for the moment a person
// decides to upload (backend/publish.mjs reads this; nothing here runs while editing). Plain data:
// edit a line when a platform changes. Each fact is said as "usually", never as legal advice.
//
//   song, footage  what usually happens to a video with a commercial song or with others' footage
//   library        the platform's own music, and who gets it
//   limits         length and shape that matter for the edit
//   credit         where the credits text goes
//   help           the platform's own help pages
//   confirmed      the fields read on those help pages (checked 2026-11-22); every other field is
//                  from general knowledge and is unverified: check the help page before relying on it
//
// `shape` is the frame the platform is made for: "portrait" (9:16), "landscape" (16:9) or "any".

export const PLATFORMS = Object.freeze([
  {
    id: "youtube", name: "YouTube", match: /\byoutube\b|\byt\b|\blong[- ]?form\b/i, shape: "landscape",
    song: "a commercial song usually gets a Content ID claim: the video usually stays up with ads (the owner may share the money), or is blocked, sometimes only in some countries",
    footage: "official studio or network footage usually gets a Content ID claim too; a long stretch of it is the most likely to be blocked",
    library: "the YouTube Audio Library is free to use; some tracks need a credit line",
    limits: "long video: any length, 16:9 best",
    credit: "the description",
    help: ["https://support.google.com/youtube/answer/6013276", "https://support.google.com/youtube/answer/2797370"],
    confirmed: ["song", "footage"],
  },
  {
    id: "shorts", name: "YouTube Shorts", match: /\bshorts?\b/i, shape: "portrait",
    song: "a commercial song usually gets a Content ID claim, and a claimed Short of 1 to 3 minutes is blocked while the claim is active",
    footage: "official footage usually gets a Content ID claim; on a Short that usually means it is blocked",
    library: "Shorts can use the YouTube Audio Library and the songs in the Shorts sound picker (post with the picker's song instead of your own copy)",
    limits: "up to 3 minutes, square or vertical (9:16); wider is treated as a long video",
    credit: "the description",
    help: ["https://support.google.com/youtube/answer/6013276", "https://support.google.com/youtube/answer/15424877"],
    confirmed: ["song", "limits"],
  },
  {
    id: "tiktok", name: "TikTok", match: /\btik[- ]?tok\b/i, shape: "portrait",
    song: "a commercial song in the file is usually muted or the video removed; post with a song from TikTok's own sound library instead",
    footage: "others' footage is usually left up unless the owner reports it; a report usually takes it down",
    library: "TikTok's own sound library; business accounts usually get a smaller one (the Commercial Music Library)",
    limits: "vertical 9:16, up to 10 minutes",
    credit: "the caption",
    help: ["https://support.tiktok.com/en/using-tiktok/creating-videos/using-sounds-on-tiktok"],
    confirmed: [],
  },
  {
    id: "instagram", name: "Instagram", match: /\binsta(?:gram)?\b|\breels?\b|\big\b/i, shape: "portrait",
    song: "a commercial song in the file is usually muted or the Reel removed, and it may not be recommended; post with a song from Instagram's own music library instead",
    footage: "others' footage is usually left up unless the owner reports it; a report usually takes it down",
    library: "Instagram's own music library; business accounts usually get a smaller library",
    limits: "Reels and Stories vertical 9:16; Reels up to 3 minutes, a Story clip up to 60 seconds; a post can be square or 4:5",
    credit: "the caption",
    help: ["https://help.instagram.com/270447560766967"],
    confirmed: [],
  },
  {
    id: "facebook", name: "Facebook", match: /\bfacebook\b|\bfb\b/i, shape: "any",
    song: "Meta's matching usually finds a commercial song, then the video is usually muted, blocked or the owner earns the ad money",
    footage: "Meta's matching usually finds official footage the same way",
    library: "Meta's Sound Collection (free to use); the music in Facebook's own picker is usually limited on business pages",
    limits: "Reels vertical 9:16; feed video any shape",
    credit: "the post text",
    help: ["https://www.facebook.com/business/help"],
    confirmed: [],
  },
  {
    id: "x", name: "X", match: /\btwitter\b|\bx\.com\b|\b(?:on|to|for) x\b|^\s*x\s*$/i, shape: "any",
    song: "X usually acts after the owner reports a post: the post is usually taken down or the media disabled",
    footage: "the same: usually acts after a report from the owner",
    library: "no music library of its own",
    limits: "a free account's video is about 2 minutes 20 seconds; a paid account's is much longer; landscape, square or vertical",
    credit: "the post text",
    help: ["https://help.x.com/en/rules-and-policies/copyright-policy"],
    confirmed: [],
  },
  {
    id: "snapchat", name: "Snapchat Spotlight", match: /\bsnap(?:chat)?\b|\bspotlight\b/i, shape: "portrait",
    song: "a commercial song in the file is usually removed or muted; use a sound from Snapchat's own library",
    footage: "others' footage is usually left up unless the owner reports it",
    library: "Snapchat's own sound library",
    limits: "vertical 9:16, up to 60 seconds",
    credit: "the description",
    help: ["https://help.snapchat.com/hc/en-us/articles/7012304746644"],
    confirmed: [],
  },
  {
    id: "twitch", name: "Twitch clips", match: /\btwitch\b/i, shape: "landscape",
    song: "a commercial song usually gets the clip or its audio taken down after the owner reports it",
    footage: "others' footage usually stays up until the owner reports it",
    library: "Soundtrack by Twitch (music that is safe on a stream, not for uploads elsewhere)",
    limits: "clips up to 60 seconds, 16:9 (a vertical version can be made in the clip editor)",
    credit: "the clip title",
    help: ["https://help.twitch.tv/s/article/dmca-and-copyright-faq"],
    confirmed: [],
  },
  {
    id: "vimeo", name: "Vimeo", match: /\bvimeo\b/i, shape: "landscape",
    song: "Vimeo usually removes a video after the owner reports it, and may match uploads to music it knows",
    footage: "usually acts after the owner reports it",
    library: "Vimeo's own music store (paid)",
    limits: "any length, any shape",
    credit: "the description",
    help: ["https://vimeo.com/help/guidelines/copyright"],
    confirmed: [],
  },
]);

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
