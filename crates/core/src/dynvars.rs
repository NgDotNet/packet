//! `{{$name}}` generators. Word lists and formats are our own.
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rand::RngExt;
mod words;
use words::*;

/// All dynamic variables as (name without `$`, description).
pub const ALL: &[(&str, &str)] = &[
    ("guid", "Version 4 UUID"),
    ("timestamp", "Current Unix time in seconds"),
    ("isoTimestamp", "Current UTC time in ISO 8601"),
    ("randomInt", "Integer from 0 to 1000"),
    ("randomPhoneNumber", "10-digit phone number"),
    ("randomPhoneNumberExt", "Phone number with a 2-digit prefix"),
    ("randomLocale", "Two-letter language code"),
    ("randomWords", "A few words"),
    ("randomFilePath", "File path"),
    ("randomDirectoryPath", "Directory path"),
    ("randomCity", "City name"),
    ("randomStreetName", "Street name"),
    ("randomStreetAddress", "Street address with number"),
    ("randomCountry", "Country name"),
    ("randomCountryCode", "ISO 3166 alpha-2 country code"),
    ("randomLatitude", "Latitude"),
    ("randomLongitude", "Longitude"),
    ("randomColor", "Color name"),
    ("randomDepartment", "Shop department"),
    ("randomProductName", "Product name"),
    ("randomProductAdjective", "Product adjective"),
    ("randomProductMaterial", "Product material"),
    ("randomProduct", "Kind of product"),
    ("randomCompanyName", "Company name"),
    ("randomCompanySuffix", "Company suffix"),
    ("randomCatchPhrase", "Marketing catch phrase"),
    ("randomBs", "Business-speak phrase"),
    ("randomCatchPhraseAdjective", "Catch phrase adjective"),
    ("randomCatchPhraseDescriptor", "Catch phrase descriptor"),
    ("randomCatchPhraseNoun", "Catch phrase noun"),
    ("randomBsAdjective", "Business-speak adjective"),
    ("randomBsBuzz", "Business-speak verb"),
    ("randomBsNoun", "Business-speak noun"),
    ("randomDatabaseColumn", "Database column name"),
    ("randomDatabaseType", "Database column type"),
    ("randomDatabaseCollation", "Database collation"),
    ("randomDatabaseEngine", "Database storage engine"),
    ("randomDatePast", "Date and time in the past year"),
    ("randomDateFuture", "Date and time in the next year"),
    ("randomDateRecent", "Date and time in the last day"),
    ("randomMonth", "Month name"),
    ("randomWeekday", "Weekday name"),
    ("randomBankAccount", "8-digit account number"),
    ("randomBankAccountName", "Account type name"),
    ("randomCreditCardMask", "Last four digits of a card"),
    ("randomPrice", "Price from 0.00 to 1000.00"),
    ("randomTransactionType", "Transaction type"),
    ("randomCurrencyCode", "ISO 4217 currency code"),
    ("randomCurrencyName", "Currency name"),
    ("randomCurrencySymbol", "Currency symbol"),
    ("randomBitcoin", "Bitcoin-style address"),
    ("randomBankAccountIban", "IBAN with valid check digits"),
    ("randomBankAccountBic", "Bank identifier code"),
    ("randomAbbreviation", "Technical abbreviation"),
    ("randomAdjective", "Adjective"),
    ("randomNoun", "Noun"),
    ("randomVerb", "Verb"),
    ("randomIngverb", "Verb ending in -ing"),
    ("randomPhrase", "Technical-sounding sentence"),
    ("randomAvatarImage", "Avatar image URL"),
    ("randomImageUrl", "Image URL"),
    ("randomAbstractImage", "Abstract image URL"),
    ("randomAnimalsImage", "Animal image URL"),
    ("randomBusinessImage", "Business image URL"),
    ("randomCatsImage", "Cat image URL"),
    ("randomCityImage", "City image URL"),
    ("randomFoodImage", "Food image URL"),
    ("randomNightlifeImage", "Nightlife image URL"),
    ("randomFashionImage", "Fashion image URL"),
    ("randomPeopleImage", "Portrait image URL"),
    ("randomNatureImage", "Nature image URL"),
    ("randomSportsImage", "Sports image URL"),
    ("randomTransportImage", "Transport image URL"),
    ("randomImageDataUri", "Small SVG image as a data URI"),
    ("randomEmail", "E-mail address"),
    ("randomExampleEmail", "E-mail address at an example domain"),
    ("randomUserName", "User name"),
    ("randomProtocol", "http or https"),
    ("randomUrl", "Web URL"),
    ("randomDomainName", "Domain name"),
    ("randomDomainSuffix", "Domain suffix"),
    ("randomDomainWord", "Domain label without dots"),
    ("randomIP", "IPv4 address"),
    ("randomUserAgent", "Browser user agent"),
    ("randomHexColor", "Color as #rrggbb"),
    ("randomMACAddress", "MAC address"),
    ("randomPassword", "15 letters and digits"),
    ("randomLoremWord", "Lorem ipsum word"),
    ("randomLoremWords", "Lorem ipsum words"),
    ("randomLoremSentence", "Lorem ipsum sentence"),
    ("randomLoremSlug", "Lorem ipsum URL slug"),
    ("randomLoremSentences", "2 to 6 lorem ipsum sentences"),
    ("randomLoremParagraph", "Lorem ipsum paragraph"),
    ("randomLoremParagraphs", "Three lorem ipsum paragraphs"),
    ("randomLoremText", "Lorem ipsum text of varying length"),
    ("randomLoremLines", "1 to 5 lines of lorem ipsum"),
    ("randomFirstName", "First name"),
    ("randomLastName", "Last name"),
    ("randomFullName", "First and last name"),
    ("randomJobTitle", "Job title"),
    ("randomNamePrefix", "Name prefix"),
    ("randomNameSuffix", "Name suffix"),
    ("randomJobDescriptor", "Job level"),
    ("randomJobArea", "Job area"),
    ("randomJobType", "Job role"),
    ("randomUUID", "Version 4 UUID"),
    ("randomBoolean", "true or false"),
    ("randomWord", "One word"),
    ("randomAlphaNumeric", "One letter or digit"),
    ("randomFileName", "File name with any extension"),
    ("randomCommonFileName", "File name with a common extension"),
    ("randomMimeType", "MIME type"),
    ("randomCommonFileType", "Common kind of file"),
    ("randomCommonFileExt", "Common file extension"),
    ("randomFileType", "Kind of file"),
    ("randomFileExt", "File extension"),
    ("randomSemver", "Semantic version number"),
];

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const DIGITS: &[u8] = b"0123456789";
const HEX: &[u8] = b"0123456789abcdef";
const BASE58: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn num(min: i64, max: i64) -> i64 { rand::rng().random_range(min..=max) }
fn pick(list: &[&'static str]) -> &'static str { list[rand::rng().random_range(0..list.len())] }
fn chars(set: &[u8], n: usize) -> String { let mut r = rand::rng(); (0..n).map(|_| set[r.random_range(0..set.len())] as char).collect() }
fn many(list: &[&'static str], min: i64, max: i64, sep: &str) -> String { (0..num(min, max)).map(|_| pick(list)).collect::<Vec<_>>().join(sep) }
fn lines(min: i64, max: i64, sep: &str, f: fn() -> String) -> String { (0..num(min, max)).map(|_| f()).collect::<Vec<_>>().join(sep) }
fn capitalized(s: String) -> String { let mut c = s.chars(); c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default() }
fn sentence() -> String { capitalized(many(LOREM, 4, 12, " ")) + "." }
fn paragraph() -> String { lines(3, 6, " ", sentence) }
fn date(d: DateTime<Utc>) -> String { d.format("%a %b %d %Y %H:%M:%S GMT+0000").to_string() }
fn domain_word() -> String { pick(LAST_NAMES).to_lowercase() }
fn domain() -> String { format!("{}.{}", domain_word(), pick(DOMAIN_SUFFIXES)) }
fn user_name() -> String { format!("{}{}{}", pick(FIRST_NAMES), pick(&[".", "_", ""]), pick(LAST_NAMES)).to_lowercase() + &num(1, 99).to_string() }
fn email(domain: String) -> String { format!("{}@{domain}", user_name()) }
fn image(topic: &str) -> String { format!("https://loremflickr.com/640/480/{topic}?lock={}", num(1, 99_999)) }
fn file_name(exts: &[&'static str]) -> String { format!("{}_{}.{}", pick(NOUNS).replace(' ', "_"), pick(ADJECTIVES), pick(exts)) }
fn dir_path() -> String { format!("/{}/{}", pick(DIRS), many(NOUNS, 1, 2, "/")) }

/// IBAN whose check digits satisfy the ISO 7064 mod 97-10 rule.
fn iban() -> String {
    let (country, len) = [("DE", 18), ("GB", 14), ("NL", 10), ("FR", 23), ("ES", 20)][num(0, 4) as usize];
    let bank = if country == "GB" || country == "NL" { chars(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ", 4) } else { chars(DIGITS, 4) };
    let bban = bank + &chars(DIGITS, len - 4);
    let rem = bban.chars().chain(country.chars()).chain("00".chars()).fold(0u32, |r, c| {
        let v = c.to_digit(36).unwrap_or(0);
        (r * if v > 9 { 100 } else { 10 } + v) % 97
    });
    format!("{country}{:02}{bban}", 98 - rem)
}

/// Value for a dynamic variable; `name` has no leading `$`.
pub fn generate(name: &str) -> Option<String> {
    let now = Utc::now();
    Some(match name {
        "guid" | "randomUUID" => uuid::Uuid::new_v4().to_string(),
        "timestamp" => ((now.timestamp_millis() + 500) / 1000).to_string(),
        "isoTimestamp" => now.to_rfc3339_opts(SecondsFormat::Millis, true),
        "randomInt" => num(0, 1000).to_string(),
        "randomPhoneNumber" => format!("{}-{}-{}", num(200, 999), num(200, 999), chars(DIGITS, 4)),
        "randomPhoneNumberExt" => format!("{}-{}-{}-{}", num(10, 99), num(200, 999), num(200, 999), chars(DIGITS, 4)),
        "randomLocale" => pick(LOCALES).into(),
        "randomWords" => many(WORDS, 2, 6, " "),
        "randomFilePath" => format!("{}/{}", dir_path(), file_name(FILE_EXTS)),
        "randomDirectoryPath" => dir_path(),
        "randomCity" => pick(CITIES).into(),
        "randomStreetName" => format!("{} {}", pick(LAST_NAMES), pick(STREET_SUFFIXES)),
        "randomStreetAddress" => format!("{} {} {}", num(1, 9999), pick(LAST_NAMES), pick(STREET_SUFFIXES)),
        "randomCountry" => pick(COUNTRIES).split_once('|')?.1.into(),
        "randomCountryCode" => pick(COUNTRIES).split_once('|')?.0.into(),
        "randomLatitude" => format!("{:.4}", num(-900_000, 900_000) as f64 / 10_000.0),
        "randomLongitude" => format!("{:.4}", num(-1_800_000, 1_800_000) as f64 / 10_000.0),
        "randomColor" => pick(COLORS).into(),
        "randomDepartment" => pick(DEPARTMENTS).into(),
        "randomProductName" => format!("{} {} {}", pick(PRODUCT_ADJECTIVES), pick(MATERIALS), pick(PRODUCTS)),
        "randomProductAdjective" => pick(PRODUCT_ADJECTIVES).into(),
        "randomProductMaterial" => pick(MATERIALS).into(),
        "randomProduct" => pick(PRODUCTS).into(),
        "randomCompanyName" => match num(0, 2) {
            0 => format!("{} {}", pick(LAST_NAMES), pick(COMPANY_SUFFIXES)),
            1 => format!("{}-{}", pick(LAST_NAMES), pick(LAST_NAMES)),
            _ => format!("{}, {} and {}", pick(LAST_NAMES), pick(LAST_NAMES), pick(LAST_NAMES)),
        },
        "randomCompanySuffix" => pick(COMPANY_SUFFIXES).into(),
        "randomCatchPhrase" => format!("{} {} {}", pick(PHRASE_ADJECTIVES), pick(PHRASE_DESCRIPTORS), pick(PHRASE_NOUNS)),
        "randomBs" => format!("{} {} {}", pick(BUZZ_VERBS), pick(BUZZ_ADJECTIVES), pick(BUZZ_NOUNS)),
        "randomCatchPhraseAdjective" => pick(PHRASE_ADJECTIVES).into(),
        "randomCatchPhraseDescriptor" => pick(PHRASE_DESCRIPTORS).into(),
        "randomCatchPhraseNoun" => pick(PHRASE_NOUNS).into(),
        "randomBsAdjective" => pick(BUZZ_ADJECTIVES).into(),
        "randomBsBuzz" => pick(BUZZ_VERBS).into(),
        "randomBsNoun" => pick(BUZZ_NOUNS).into(),
        "randomDatabaseColumn" => pick(DB_COLUMNS).into(),
        "randomDatabaseType" => pick(DB_TYPES).into(),
        "randomDatabaseCollation" => pick(DB_COLLATIONS).into(),
        "randomDatabaseEngine" => pick(DB_ENGINES).into(),
        "randomDatePast" => date(now - Duration::seconds(num(1, 31_536_000))),
        "randomDateFuture" => date(now + Duration::seconds(num(60, 31_536_000))),
        "randomDateRecent" => date(now - Duration::seconds(num(1, 86_400))),
        "randomMonth" => pick(MONTHS).into(),
        "randomWeekday" => pick(WEEKDAYS).into(),
        "randomBankAccount" => chars(DIGITS, 8),
        "randomBankAccountName" => format!("{} account", pick(ACCOUNT_KINDS)),
        "randomCreditCardMask" => chars(DIGITS, 4),
        "randomPrice" => format!("{:.2}", num(0, 100_000) as f64 / 100.0),
        "randomTransactionType" => pick(TRANSACTION_TYPES).into(),
        "randomCurrencyCode" => pick(CURRENCIES).split('|').next()?.into(),
        "randomCurrencyName" => pick(CURRENCIES).split('|').nth(1)?.into(),
        "randomCurrencySymbol" => pick(CURRENCIES).split('|').nth(2)?.into(),
        "randomBitcoin" => format!("1{}", chars(BASE58, num(25, 33) as usize)),
        "randomBankAccountIban" => iban(),
        "randomBankAccountBic" => format!("{}{}{}{}", chars(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ", 4), pick(COUNTRIES).split_once('|')?.0, chars(b"ABCDEFGHIJKLMNPQRSTUVWXYZ23456789", 2), pick(&["", "XXX"])),
        "randomAbbreviation" => pick(ABBREVIATIONS).into(),
        "randomAdjective" => pick(ADJECTIVES).into(),
        "randomNoun" => pick(NOUNS).into(),
        "randomVerb" => pick(VERBS).split('|').next()?.into(),
        "randomIngverb" => pick(VERBS).split_once('|')?.1.into(),
        "randomPhrase" => format!("We need to {} the {} {} {}!", pick(VERBS).split('|').next()?, pick(ADJECTIVES), pick(ABBREVIATIONS), pick(NOUNS)),
        "randomAvatarImage" => format!("https://i.pravatar.cc/128?img={}", num(1, 70)),
        "randomImageUrl" => image("all"),
        "randomAbstractImage" => image("abstract"),
        "randomAnimalsImage" => image("animals"),
        "randomBusinessImage" => image("business"),
        "randomCatsImage" => image("cats"),
        "randomCityImage" => image("city"),
        "randomFoodImage" => image("food"),
        "randomNightlifeImage" => image("nightlife"),
        "randomFashionImage" => image("fashion"),
        "randomPeopleImage" => image("people"),
        "randomNatureImage" => image("nature"),
        "randomSportsImage" => image("sports"),
        "randomTransportImage" => image("transport"),
        "randomImageDataUri" => format!("data:image/svg+xml;base64,{}", B64.encode(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\"><rect width=\"64\" height=\"64\" fill=\"#{}\"/></svg>", chars(HEX, 6)))),
        "randomEmail" => email(domain()),
        "randomExampleEmail" => email(format!("example.{}", pick(&["com", "net", "org"]))),
        "randomUserName" => user_name(),
        "randomProtocol" => pick(&["http", "https"]).into(),
        "randomUrl" => format!("{}://{}", pick(&["http", "https"]), domain()),
        "randomDomainName" => domain(),
        "randomDomainSuffix" => pick(DOMAIN_SUFFIXES).into(),
        "randomDomainWord" => domain_word(),
        "randomIP" => format!("{}.{}.{}.{}", num(1, 254), num(0, 255), num(0, 255), num(1, 254)),
        "randomUserAgent" => { let v = num(100, 140); pick(USER_AGENTS).replace("{v}", &v.to_string()) }
        "randomHexColor" => format!("#{}", chars(HEX, 6)),
        "randomMACAddress" => (0..6).map(|_| chars(HEX, 2)).collect::<Vec<_>>().join(":"),
        "randomPassword" => chars(ALNUM, 15),
        "randomLoremWord" => pick(LOREM).into(),
        "randomLoremWords" => many(LOREM, 3, 6, " "),
        "randomLoremSentence" => sentence(),
        "randomLoremSlug" => many(LOREM, 3, 5, "-"),
        "randomLoremSentences" => lines(2, 6, " ", sentence),
        "randomLoremParagraph" => paragraph(),
        "randomLoremParagraphs" => lines(3, 3, "\n", paragraph),
        "randomLoremText" => if num(0, 1) == 0 { paragraph() } else { sentence() },
        "randomLoremLines" => lines(1, 5, "\n", sentence),
        "randomFirstName" => pick(FIRST_NAMES).into(),
        "randomLastName" => pick(LAST_NAMES).into(),
        "randomFullName" => format!("{} {}", pick(FIRST_NAMES), pick(LAST_NAMES)),
        "randomJobTitle" => format!("{} {} {}", pick(JOB_DESCRIPTORS), pick(JOB_AREAS), pick(JOB_TYPES)),
        "randomNamePrefix" => pick(&["Mr.", "Mrs.", "Ms.", "Miss", "Dr.", "Prof."]).into(),
        "randomNameSuffix" => pick(&["Jr.", "Sr.", "I", "II", "III", "IV", "MD", "DDS", "PhD"]).into(),
        "randomJobDescriptor" => pick(JOB_DESCRIPTORS).into(),
        "randomJobArea" => pick(JOB_AREAS).into(),
        "randomJobType" => pick(JOB_TYPES).into(),
        "randomBoolean" => (num(0, 1) == 1).to_string(),
        "randomWord" => pick(WORDS).into(),
        "randomAlphaNumeric" => chars(&[LOWER, DIGITS].concat(), 1),
        "randomFileName" => file_name(FILE_EXTS),
        "randomCommonFileName" => file_name(COMMON_EXTS),
        "randomMimeType" => pick(MIME_TYPES).into(),
        "randomCommonFileType" => pick(&["video", "audio", "image", "text", "application"]).into(),
        "randomCommonFileExt" => pick(COMMON_EXTS).into(),
        "randomFileType" => pick(&["video", "audio", "image", "text", "application", "font", "model", "message", "multipart"]).into(),
        "randomFileExt" => pick(FILE_EXTS).into(),
        "randomSemver" => format!("{}.{}.{}", num(0, 9), num(0, 9), num(0, 9)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn every_listed_name_generates() {
        assert_eq!(ALL.len(), 117);
        let mut seen = std::collections::HashSet::new();
        for (n, d) in ALL {
            assert!(seen.insert(*n), "duplicate {n}");
            assert!(!d.is_empty() && !generate(n).expect(n).is_empty(), "{n}");
        }
        assert!(generate("nope").is_none());
    }

    #[test] fn formats() {
        assert!(generate("timestamp").unwrap().parse::<i64>().unwrap() > 1_700_000_000);
        assert_eq!(generate("randomPassword").unwrap().len(), 15);
        for _ in 0..50 {
            let i = iban();
            let moved = format!("{}{}", &i[4..], &i[..4]);
            let rem = moved.chars().fold(0u32, |r, c| { let v = c.to_digit(36).unwrap(); (r * if v > 9 { 100 } else { 10 } + v) % 97 });
            assert_eq!(rem, 1, "{i}");
        }
    }
}
