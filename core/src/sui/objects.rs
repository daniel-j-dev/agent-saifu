//! The objects an address holds besides its coins: NFTs, name registrations, capabilities and
//! everything else, including what sits in the Sui kiosks it owns (most traded NFTs do).
//!
//! Names, descriptions and image addresses are written by whoever made the object, and anyone
//! can send an object to any address, so all of it is cleaned and shortened here.

use sui_sdk_types::Address;

use super::gql::{Gql, nodes, page_info, text_of, u64_of};
use crate::eth::explorer::sanitize_text_max;
use crate::json::Value;
use crate::media::normalize_image_url;

pub const DEFAULT_OBJECTS: usize = 20;
pub const MAX_OBJECTS: usize = 50;
/// Coins are skipped, so a page of other objects can take several requests.
const MAX_SCANS: usize = 10;
const SCAN_PAGE: i64 = 50;
/// The node bounds how much display text one answer holds. Objects that keep their picture
/// on-chain can exceed it, and then fewer are read at a time.
const SMALL_PAGE: i64 = 10;
const MAX_KIOSK_ITEMS: usize = 100;
const MAX_NAME_CHARS: usize = 80;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_CURSOR_CHARS: usize = 2048;

const COIN_PREFIX: &str =
    "0x0000000000000000000000000000000000000000000000000000000000000002::coin::Coin<";
const KIOSK_CAP: &str =
    "0x0000000000000000000000000000000000000000000000000000000000000002::kiosk::KioskOwnerCap";
const KIOSK_ITEM: &str =
    "0x0000000000000000000000000000000000000000000000000000000000000002::kiosk::Item";
/// Mysten's kiosk for items that enforce royalties; it wraps the owner capability (mainnet).
const PERSONAL_KIOSK_CAP: &str = "0x0cb4bcc0560340eb1a1b929cabe56b33fc6449820ec8c1980d69bb98b649b802::personal_kiosk::PersonalKioskCap";

/// Display keys that hold the picture, the standard one first.
const IMAGE_KEYS: [&str; 6] = [
    "image_url",
    "img_url",
    "image",
    "thumbnail_url",
    "media_url",
    "url",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiObject {
    pub id: Address,
    pub version: u64,
    pub type_repr: String,
    pub name: String,
    pub description: Option<String>,
    /// An `https` or inline `data:image/` URL.
    pub image_url: Option<String>,
    /// Whether its type allows `public_transfer`.
    pub transferable: bool,
    /// The kiosk that holds it, when it is not held directly.
    pub kiosk: Option<Address>,
    /// The kiosk this object is the owner capability of.
    opens_kiosk: Option<Address>,
}

#[derive(Debug, Default)]
pub struct ObjectPage {
    pub objects: Vec<SuiObject>,
    pub next_cursor: Option<String>,
    pub warnings: Vec<String>,
}

/// `0x2::kiosk::KioskOwnerCap` -> `KioskOwnerCap`; type arguments are left out.
pub fn type_name(type_repr: &str) -> String {
    let outer = type_repr.split('<').next().unwrap_or(type_repr);
    sanitize_text_max(outer.rsplit("::").next().unwrap_or(outer), MAX_NAME_CHARS)
}

fn label(fields: Option<&Value>, key: &str, max: usize) -> Option<String> {
    fields
        .and_then(|f| f.get(key))
        .and_then(Value::as_str)
        .map(|t| sanitize_text_max(t, max))
        .filter(|t| !t.is_empty())
}

fn image_of(fields: Option<&Value>) -> Option<String> {
    let fields = fields?;
    IMAGE_KEYS
        .iter()
        .filter_map(|key| fields.get(key)?.as_str())
        .find_map(normalize_image_url)
}

fn opened_kiosk(type_repr: &str, json: Option<&Value>) -> Option<Address> {
    let cap = match type_repr {
        KIOSK_CAP => json?,
        PERSONAL_KIOSK_CAP => json?.get("cap")?,
        _ => return None,
    };
    cap.get("for")?.as_str()?.parse().ok()
}

/// `None` for coins (they are balances) and for anything the node did not describe.
fn parse_object(node: &Value, kiosk: Option<Address>) -> Option<SuiObject> {
    let contents = node.get("contents")?;
    let type_repr = text_of(contents.get("type").and_then(|t| t.get("repr")))?;
    if type_repr.starts_with(COIN_PREFIX) {
        return None;
    }
    let json = contents.get("json");
    let display = contents.get("display").and_then(|d| d.get("output"));
    Some(SuiObject {
        id: node.get("address")?.as_str()?.parse().ok()?,
        version: u64_of(node.get("version"))?,
        name: label(display, "name", MAX_NAME_CHARS)
            .or_else(|| label(json, "name", MAX_NAME_CHARS))
            .unwrap_or_else(|| type_name(&type_repr)),
        description: label(display, "description", MAX_DESCRIPTION_CHARS)
            .or_else(|| label(json, "description", MAX_DESCRIPTION_CHARS)),
        image_url: image_of(display).or_else(|| image_of(json)),
        transferable: node.get("hasPublicTransfer").and_then(Value::as_bool) == Some(true),
        opens_kiosk: opened_kiosk(&type_repr, json),
        kiosk,
        type_repr,
    })
}

const OBJECT_FIELDS: &str =
    "address version hasPublicTransfer contents { type { repr } json display { output } }";

impl Gql<'_> {
    /// Runs a paged query, with smaller pages when the node refuses the size of the answer.
    fn object_connection(
        &self,
        query: &str,
        owner: &Address,
        after: Option<&str>,
        page: &mut i64,
        field: &str,
    ) -> Result<Option<Value>, String> {
        loop {
            let variables = vec![
                ("a", Value::String(owner.to_string())),
                ("n", Value::int(*page)),
                ("after", after.map_or(Value::Null, Value::str)),
            ];
            match self.run(query, variables) {
                Ok(data) => {
                    return Ok(data.get("address").and_then(|a| a.get(field)).cloned());
                }
                Err(e) if *page > SMALL_PAGE && e.starts_with("Sui node error") => {
                    *page = SMALL_PAGE;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// One page of the address's objects without its coins, plus the contents of every kiosk
    /// whose owner capability is on that page.
    pub fn owned_objects(
        &self,
        owner: &Address,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ObjectPage, String> {
        if cursor.is_some_and(|c| c.is_empty() || c.len() > MAX_CURSOR_CHARS) {
            return Err("'cursor' must be a next_cursor from an earlier answer".to_string());
        }
        let limit = limit.clamp(1, MAX_OBJECTS);
        let query = format!(
            "query($a: SuiAddress!, $n: Int!, $after: String) {{ address(address: $a) {{ objects(first: $n, after: $after) {{ pageInfo {{ hasNextPage endCursor }} edges {{ cursor node {{ {OBJECT_FIELDS} }} }} }} }} }}"
        );
        let mut out = ObjectPage::default();
        let mut after = cursor.map(str::to_string);
        let mut page = SCAN_PAGE;
        'scan: for _ in 0..MAX_SCANS {
            let found =
                self.object_connection(&query, owner, after.as_deref(), &mut page, "objects")?;
            let Some(connection) = found else {
                after = None;
                break;
            };
            let edges = connection
                .get("edges")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            // The cursor of the last object taken, so the next page starts right behind it.
            let mut last = after.clone();
            for edge in edges {
                let object = edge.get("node").and_then(|n| parse_object(n, None));
                if object.is_some() && out.objects.len() == limit {
                    after = last;
                    break 'scan;
                }
                out.objects.extend(object);
                last = text_of(edge.get("cursor"));
            }
            after = page_info(&connection);
            if after.is_none() {
                break;
            }
        }
        out.next_cursor = after;
        self.add_kiosk_items(&mut out);
        Ok(out)
    }

    /// A kiosk that cannot be read is reported and does not hide the other objects.
    fn add_kiosk_items(&self, out: &mut ObjectPage) {
        let mut kiosks: Vec<Address> = vec![];
        for kiosk in out.objects.iter().filter_map(|o| o.opens_kiosk) {
            if !kiosks.contains(&kiosk) {
                kiosks.push(kiosk);
            }
        }
        let mut left = MAX_KIOSK_ITEMS;
        for kiosk in kiosks {
            match self.kiosk_items(&kiosk, left) {
                Ok((items, complete)) => {
                    left -= items.len();
                    out.objects.extend(items);
                    if !complete {
                        out.warnings.push(format!(
                            "not everything in kiosk {kiosk} is listed; at most {MAX_KIOSK_ITEMS} kiosk items are shown per call"
                        ));
                    }
                }
                Err(e) => out.warnings.push(format!(
                    "the contents of kiosk {kiosk} could not be read: {e}"
                )),
            }
        }
    }

    /// Up to `max` items of a kiosk, and whether those are all.
    fn kiosk_items(&self, kiosk: &Address, max: usize) -> Result<(Vec<SuiObject>, bool), String> {
        let query = format!(
            "query($a: SuiAddress!, $n: Int!, $after: String) {{ address(address: $a) {{ dynamicFields(first: $n, after: $after) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ name {{ type {{ repr }} }} value {{ ... on MoveObject {{ {OBJECT_FIELDS} }} }} }} }} }} }}"
        );
        let mut items = vec![];
        let mut after: Option<String> = None;
        let mut page = SCAN_PAGE;
        for _ in 0..MAX_SCANS {
            let found = self.object_connection(
                &query,
                kiosk,
                after.as_deref(),
                &mut page,
                "dynamicFields",
            )?;
            let Some(connection) = found else {
                return Ok((items, true));
            };
            for field in nodes(Some(&connection)) {
                // A kiosk also keeps listings, locks and extensions as fields.
                let name = field
                    .get("name")
                    .and_then(|n| n.get("type"))
                    .and_then(|t| t.get("repr"))
                    .and_then(Value::as_str);
                if name != Some(KIOSK_ITEM) {
                    continue;
                }
                let Some(item) = field
                    .get("value")
                    .and_then(|v| parse_object(v, Some(*kiosk)))
                else {
                    continue;
                };
                if items.len() == max {
                    return Ok((items, false));
                }
                items.push(item);
            }
            after = page_info(&connection);
            if after.is_none() {
                return Ok((items, true));
            }
        }
        Ok((items, false))
    }

    /// The icon each coin type's metadata names, in the order asked; `None` where it has none.
    pub fn coin_icons(&self, coin_types: &[String]) -> Result<Vec<Option<String>>, String> {
        /// Each needs a lookup in the node's store, which limits them per request.
        const PER_REQUEST: usize = 10;
        let mut icons = vec![];
        for chunk in coin_types.chunks(PER_REQUEST) {
            let names: Vec<(String, String)> = (0..chunk.len())
                .map(|i| (format!("t{i}"), format!("c{i}")))
                .collect();
            let declared: Vec<String> = names
                .iter()
                .map(|(t, _)| format!("${t}: String!"))
                .collect();
            let fields: Vec<String> = names
                .iter()
                .map(|(t, c)| format!("{c}: coinMetadata(coinType: ${t}) {{ iconUrl }}"))
                .collect();
            let query = format!("query({}) {{ {} }}", declared.join(", "), fields.join(" "));
            let variables = names
                .iter()
                .zip(chunk)
                .map(|((t, _), coin)| (t.as_str(), Value::str(coin)))
                .collect();
            let data = self.run(&query, variables)?;
            icons.extend(names.iter().map(|(_, c)| {
                data.get(c)
                    .and_then(|m| m.get("iconUrl"))
                    .and_then(Value::as_str)
                    .and_then(normalize_image_url)
            }));
        }
        Ok(icons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sui::gql::tests::OWNER;
    use crate::sui::network::SuiNetwork;
    use crate::sui::testing::SuiMock;

    fn id(n: u8) -> String {
        format!("0x{}", format!("{n:02x}").repeat(32))
    }

    fn node(n: u8, type_repr: &str, json: &str, display: &str) -> String {
        format!(
            r#"{{"address":"{}","version":{n},"hasPublicTransfer":true,"contents":{{"type":{{"repr":"{type_repr}"}},"json":{json},"display":{display}}}}}"#,
            id(n)
        )
    }

    fn nft(n: u8) -> String {
        node(
            n,
            "0xabc::walrus::Nft",
            "{}",
            &format!(r#"{{"output":{{"name":"Walrus {n}","image_url":"ipfs://Qm{n}"}}}}"#),
        )
    }

    fn coin(n: u8) -> String {
        node(
            n,
            &format!("{COIN_PREFIX}0x2::sui::SUI>"),
            r#"{"balance":"1"}"#,
            "null",
        )
    }

    /// Edge cursors are `c<index>` counted from `first`.
    fn page(first: usize, next: bool, nodes: &[String]) -> String {
        let edges: Vec<String> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| format!(r#"{{"cursor":"c{}","node":{n}}}"#, first + i))
            .collect();
        format!(
            r#"{{"address":{{"objects":{{"pageInfo":{{"hasNextPage":{next},"endCursor":"c{}"}},"edges":[{}]}}}}}}"#,
            first + nodes.len() - 1,
            edges.join(",")
        )
    }

    fn kiosk_page(next: bool, fields: &[String]) -> String {
        format!(
            r#"{{"address":{{"dynamicFields":{{"pageInfo":{{"hasNextPage":{next},"endCursor":"k"}},"nodes":[{}]}}}}}}"#,
            fields.join(",")
        )
    }

    fn item(value: &str) -> String {
        format!(r#"{{"name":{{"type":{{"repr":"{KIOSK_ITEM}"}}}},"value":{value}}}"#)
    }

    fn read(mock: &SuiMock, limit: usize, cursor: Option<&str>) -> Result<ObjectPage, String> {
        Gql::new(mock, SuiNetwork::Mainnet).owned_objects(&OWNER.parse().unwrap(), limit, cursor)
    }

    fn names(page: &ObjectPage) -> Vec<&str> {
        page.objects.iter().map(|o| o.name.as_str()).collect()
    }

    #[test]
    fn coins_are_left_out_and_objects_described() {
        let cap = node(3, "0x5::shop::AdminCap<0x2::sui::SUI>", "{}", "null");
        let mock = SuiMock::new().data("objects(first", &page(1, false, &[coin(1), nft(2), cap]));
        let page = read(&mock, 20, None).unwrap();
        assert_eq!(names(&page), ["Walrus 2", "AdminCap"]);
        assert_eq!(
            page.objects[0].image_url.as_deref(),
            Some("https://gateway.pinata.cloud/ipfs/Qm2")
        );
        assert_eq!(page.objects[0].id.to_string(), id(2));
        assert!(page.objects[0].transferable && page.objects[0].kiosk.is_none());
        assert_eq!(page.objects[1].image_url, None);
        assert_eq!(page.next_cursor, None);
        assert!(page.warnings.is_empty());
    }

    #[test]
    fn text_is_cleaned_and_unusable_images_are_dropped() {
        let long = "x".repeat(500);
        let display = format!(
            r#"{{"output":{{"name":"Free\u0007\nAirdrop","description":"{long}","image_url":"javascript:alert(1)","thumbnail_url":"https://a.io/t.png"}}}}"#
        );
        let fallback = r#"{"name":"From fields","url":"http://a.io/f.png"}"#;
        let mock = SuiMock::new().data(
            "objects(first",
            &page(
                1,
                false,
                &[
                    node(1, "0x5::a::A", "{}", &display),
                    node(2, "0x5::b::B", fallback, "null"),
                    node(3, "0x5::c::C", r#"{"image_url":"QmBare"}"#, "null"),
                ],
            ),
        );
        let page = read(&mock, 20, None).unwrap();
        assert_eq!(names(&page), ["FreeAirdrop", "From fields", "C"]);
        let o = &page.objects;
        assert_eq!(
            o[0].description.as_ref().unwrap().len(),
            MAX_DESCRIPTION_CHARS
        );
        assert_eq!(o[0].image_url.as_deref(), Some("https://a.io/t.png"));
        assert_eq!(o[1].image_url.as_deref(), Some("https://a.io/f.png"));
        assert_eq!(o[2].image_url, None);
    }

    #[test]
    fn a_page_ends_at_the_limit_and_continues_right_behind_it() {
        let nodes = [nft(1), coin(2), nft(3), coin(4), nft(5)];
        let mock = SuiMock::new().data("objects(first", &page(1, false, &nodes));
        let first = read(&mock, 2, None).unwrap();
        assert_eq!(names(&first), ["Walrus 1", "Walrus 3"]);
        assert_eq!(first.next_cursor.as_deref(), Some("c4"));
        // Only coins are left behind the second one: nothing more to ask for.
        let mock = SuiMock::new().data("objects(first", &page(1, false, &nodes[..4]));
        assert_eq!(read(&mock, 2, None).unwrap().next_cursor, None);
        read(&mock, 2, Some("c4")).unwrap();
        assert!(
            mock.bodies("objects(first")
                .last()
                .unwrap()
                .contains(r#""after":"c4""#)
        );
        assert!(read(&mock, 2, Some("")).is_err());
    }

    #[test]
    fn pages_of_only_coins_are_skipped_but_not_forever() {
        let mock = SuiMock::new().data_seq(
            "objects(first",
            vec![page(1, true, &[coin(1)]), page(2, false, &[nft(2)])],
        );
        let found = read(&mock, 20, None).unwrap();
        assert_eq!(names(&found), ["Walrus 2"]);
        let endless = SuiMock::new().data("objects(first", &page(1, true, &[coin(1)]));
        let found = read(&endless, 20, None).unwrap();
        assert!(found.objects.is_empty());
        assert_eq!(found.next_cursor.as_deref(), Some("c1"));
        assert_eq!(endless.post_count("objects(first"), MAX_SCANS);
    }

    #[test]
    fn kiosk_contents_are_listed_with_their_kiosk() {
        let plain = node(1, KIOSK_CAP, &format!(r#"{{"for":"{}"}}"#, id(8)), "null");
        let personal = node(
            2,
            PERSONAL_KIOSK_CAP,
            &format!(r#"{{"cap":{{"for":"{}"}}}}"#, id(9)),
            "null",
        );
        // Looks like a personal kiosk but is someone else's type: its claim is ignored.
        let fake = node(
            3,
            "0x666::personal_kiosk::PersonalKioskCap",
            &format!(r#"{{"cap":{{"for":"{}"}}}}"#, id(7)),
            "null",
        );
        let lock = r#"{"name":{"type":{"repr":"0x0000000000000000000000000000000000000000000000000000000000000002::kiosk::Lock"}},"value":{}}"#;
        let mock = SuiMock::new()
            .data("objects(first", &page(1, false, &[plain, personal, fake]))
            .data(
                &format!(r#""a":"{}""#, id(8)),
                &kiosk_page(false, &[lock.to_string(), item(&nft(4))]),
            )
            .errors(&format!(r#""a":"{}""#, id(9)), "kiosk is busy");
        let page = read(&mock, 20, None).unwrap();
        assert_eq!(page.objects.len(), 4);
        let nft = page.objects.last().unwrap();
        assert_eq!(nft.name, "Walrus 4");
        assert_eq!(nft.kiosk.unwrap().to_string(), id(8));
        assert_eq!(page.warnings.len(), 1);
        assert!(page.warnings[0].contains("kiosk is busy"));
        assert!(
            mock.bodies("dynamicFields")
                .iter()
                .all(|b| !b.contains(&id(7)))
        );
    }

    #[test]
    fn large_kiosks_are_cut_short_and_reported() {
        let cap = node(1, KIOSK_CAP, &format!(r#"{{"for":"{}"}}"#, id(8)), "null");
        let items: Vec<String> = (0..60).map(|_| item(&nft(4))).collect();
        let mock = SuiMock::new()
            .data("objects(first", &page(1, false, &[cap]))
            .data("dynamicFields", &kiosk_page(true, &items));
        let page = read(&mock, 20, None).unwrap();
        assert_eq!(page.objects.len(), 1 + MAX_KIOSK_ITEMS);
        assert!(page.warnings[0].contains("not everything"));
    }

    #[test]
    fn a_refused_answer_is_retried_with_smaller_pages() {
        let mock = SuiMock::new()
            .errors(r#""n":50"#, "display output is too large")
            .data("objects(first", &page(1, false, &[nft(1)]));
        assert_eq!(names(&read(&mock, 20, None).unwrap()), ["Walrus 1"]);
        let broken = SuiMock::new().errors("objects(first", "no");
        assert!(read(&broken, 20, None).is_err());
        assert_eq!(broken.post_count("objects(first"), 2);
        let empty = SuiMock::new().data("objects(first", r#"{"address":null}"#);
        assert!(read(&empty, 20, None).unwrap().objects.is_empty());
    }

    #[test]
    fn icons_are_read_in_batches() {
        let mock = SuiMock::new().data(
            "iconUrl",
            r#"{"c0":{"iconUrl":"https://a.io/i.svg"},"c1":{"iconUrl":""},"c2":null}"#,
        );
        let types: Vec<String> = (0..12).map(|i| format!("0x{i}::a::A")).collect();
        let icons = Gql::new(&mock, SuiNetwork::Mainnet)
            .coin_icons(&types)
            .unwrap();
        assert_eq!(icons.len(), 12);
        assert_eq!(icons[0].as_deref(), Some("https://a.io/i.svg"));
        assert_eq!((&icons[1], &icons[2]), (&None, &None));
        assert_eq!(mock.post_count("iconUrl"), 2);
        assert!(mock.bodies("iconUrl")[1].contains(r#""t1":"0x11::a::A""#));
    }

    /// Reads two real mainnet addresses: `cargo test live_objects -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the network"]
    fn live_objects_and_their_images() {
        use crate::http::UreqClient;
        use crate::media::{UreqImages, load_image};
        let http = UreqClient::new();
        let gql = Gql::new(&http, SuiNetwork::Mainnet);
        for owner in [
            // owns a personal kiosk with NFTs
            "0x61f4762be57e42c2b7c003a964930e5af46eb144d769012369e91f898c6a824c",
            // owns a SuiNS name
            "0x0570ca1336c5b53b71673b425833cc7dbda4604cfccc7f4604712a85d4c55c0f",
        ] {
            let mut cursor: Option<String> = None;
            let mut all: Vec<SuiObject> = vec![];
            for _ in 0..4 {
                let page = gql
                    .owned_objects(&owner.parse().unwrap(), 20, cursor.as_deref())
                    .unwrap();
                println!(
                    "{owner}: {} objects, warnings {:?}",
                    page.objects.len(),
                    page.warnings
                );
                all.extend(page.objects);
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert!(!all.is_empty());
            let mut ids: Vec<Address> = all.iter().map(|o| o.id).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), all.len(), "pages must not overlap");
            for o in all.iter().filter(|o| o.image_url.is_some()).take(12) {
                let url = o.image_url.as_deref().unwrap();
                let image = load_image(&UreqImages::new(), url).map(|i| i.len());
                println!(
                    "  {} | kiosk={} | {} | {image:?}",
                    o.name,
                    o.kiosk.is_some(),
                    url.chars().take(90).collect::<String>()
                );
            }
        }
    }
}
