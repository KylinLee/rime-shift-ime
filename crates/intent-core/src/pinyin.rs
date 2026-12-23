//! Complete pinyin syllable gate.
//!
//! The table is the 424-syllable inventory of the bundled `luna_pinyin`
//! dictionary (`third_party/rime-data/luna_pinyin.dict.yaml`). It deliberately
//! contains `v` spellings such as `lv`/`nve`, but not a bare `v`, because `v`
//! alone cannot be a syllable. Regenerate this table when the bundled
//! dictionary changes.

const MAX_SYLLABLE_LEN: usize = 6;
const MAX_PINYIN_LEN: usize = 32;

const SYLLABLES: [&str; 424] = [
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi", "bian", "biang",
    "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce", "cei", "cen", "ceng", "cha",
    "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong", "chou", "chu", "chua", "chuai", "chuan",
    "chuang", "chui", "chun", "chuo", "ci", "cong", "cou", "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan",
    "dang", "dao", "de", "dei", "den", "deng", "di", "dia", "dian", "diao", "die", "din", "ding", "diu", "dong", "dou",
    "du", "duan", "dui", "dun", "duo", "e", "eh", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng",
    "fiao", "fo", "fong", "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou",
    "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang", "hao", "he", "hei", "hen",
    "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui", "hun", "huo", "ji", "jia", "jian", "jiang",
    "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju", "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke",
    "kei", "ken", "keng", "kong", "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan",
    "lang", "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu", "lo",
    "long", "lou", "lu", "luan", "lun", "luo", "lv", "lvan", "lve", "ma", "mai", "man", "mang", "mao", "me", "mei",
    "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo", "mou", "mu", "na", "nai", "nan", "nang",
    "nao", "ne", "nei", "nen", "neng", "ni", "nia", "nian", "niang", "niao", "nie", "nin", "ning", "niu", "nong",
    "nou", "nu", "nuan", "nun", "nuo", "nv", "nve", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng",
    "pi", "pia", "pian", "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie",
    "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran", "rang", "rao", "re", "ren", "reng", "ri", "rong",
    "rou", "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san", "sang", "sao", "se", "sei", "sen", "seng",
    "sha", "shai", "shan", "shang", "shao", "she", "shei", "shen", "sheng", "shi", "shou", "shu", "shua", "shuai",
    "shuan", "shuang", "shui", "shun", "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta", "tai",
    "tan", "tang", "tao", "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui",
    "tun", "tuo", "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wong", "wu", "xi", "xia", "xian", "xiang",
    "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun", "ya", "yai", "yan", "yang", "yao", "ye",
    "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan", "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze",
    "zei", "zen", "zeng", "zha", "zhai", "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong",
    "zhou", "zhu", "zhua", "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan",
    "zui", "zun", "zuo",
];

/// Returns true when `letters` can be completely partitioned into syllables.
pub fn is_valid_pinyin(letters: &str) -> bool {
    if letters.is_empty() || letters.len() > MAX_PINYIN_LEN {
        return false;
    }
    if !letters.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return false;
    }

    let bytes = letters.as_bytes();
    let mut reachable = [false; MAX_PINYIN_LEN + 1];
    reachable[0] = true;
    for start in 0..bytes.len() {
        if !reachable[start] {
            continue;
        }
        let limit = MAX_SYLLABLE_LEN.min(bytes.len() - start);
        for length in 1..=limit {
            if is_syllable(&letters[start..start + length]) {
                reachable[start + length] = true;
            }
        }
    }
    reachable[bytes.len()]
}

/// Letters of a segment with digits removed.
pub fn letters_only(segment: &str) -> String {
    segment
        .chars()
        .filter(|character| character.is_ascii_lowercase())
        .collect()
}

fn is_syllable(candidate: &str) -> bool {
    SYLLABLES.binary_search(&candidate).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syllable_table_is_sorted_and_unique() {
        assert_eq!(SYLLABLES.len(), 424);
        for window in SYLLABLES.windows(2) {
            assert!(window[0] < window[1], "table order broken at {window:?}");
        }
    }

    #[test]
    fn complete_segmentation_is_required() {
        for valid in [
            "nihao",
            "zhengzaixiedaima",
            "nihaodata",
            "ni2026hao",
            "lv",
            "nve",
            "lv1",
        ] {
            let letters = letters_only(valid);
            assert!(is_valid_pinyin(&letters), "{valid} should be valid");
        }
        for invalid in ["n", "map", "and", "v", "json", "print", "nihaodat", "x1", "axios"] {
            assert!(!is_valid_pinyin(invalid), "{invalid} should be invalid");
        }
        assert!(!is_valid_pinyin(""));
        assert!(!is_valid_pinyin("NIHAO"));
    }
}
