//! Text-based anti-loop heuristics (they run in the CLI, which sees the decrypted text).

use std::collections::HashSet;

/// Words that on their own mark a courtesy or goodbye message (pt, en, es), already without accents.
const COURTESY: &[&str] = &[
    "obrigado", "obrigada", "obrigadao", "obg", "brigado", "valeu", "vlw", "agradeco", "agradecemos", "grato", "grata",
    "perfeito", "perfeita", "otimo", "otima", "excelente", "maravilha", "combinado", "fechado", "beleza", "blz",
    "show", "legal", "certo", "ok", "okay", "entendido", "anotado", "disponha", "imagina", "tchau", "abraco",
    "abracos", "abs", "ate", "mais", "logo", "breve", "sucesso", "bom", "boa", "trabalho", "tarde", "noite", "dia",
    "thanks", "thank", "thx", "ty", "great", "perfect", "awesome", "excellent", "sounds", "good", "noted", "got",
    "bye", "goodbye", "cheers", "welcome", "best", "regards", "later", "talk", "soon", "glad", "help", "helped",
    "gracias", "perfecto", "vale", "hasta", "luego", "saludos", "adios", "nada", "genial",
];

/// Filler words that do not change the courtesy nature of a message.
const FILLER: &[&str] = &[
    "a", "o", "as", "os", "e", "de", "da", "do", "pela", "pelo", "por", "para", "pra", "muito", "muita", "mesmo",
    "tudo", "sua", "seu", "voce", "vc", "nos", "eu", "foi", "um", "uma", "ajuda", "conversa", "qualquer", "coisa",
    "estamos", "estou", "aqui", "fico", "fica", "ficamos", "a", "disposicao", "the", "for", "your", "you", "so",
    "much", "very", "all", "it", "and", "to", "we", "i", "too", "again", "anytime", "here", "if", "need", "anything",
    "else", "chat", "el", "la", "por", "todo", "mucho", "muchas", "tu", "su", "ayuda", "igualmente", "tambem", "also",
];

/// Removes common accents (pt/es/fr).
pub fn fold_accents(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
            'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'Ç' => 'c',
            'Ñ' => 'n',
            other => other,
        })
        .collect()
}

fn words(text: &str) -> Vec<String> {
    fold_accents(&text.to_lowercase())
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '@')
        .filter(|w| !w.is_empty() && !w.starts_with('@'))
        .map(String::from)
        .collect()
}

/// Courtesy message: short, with no question, number, code, URL or attachment, and made
/// mostly of thank-you or goodbye words.
pub fn is_courtesy(text: &str, has_file: bool) -> bool {
    let t = text.trim();
    if has_file || t.chars().count() > 160 || t.contains('?') || t.contains("`") || t.contains("://") {
        return false;
    }
    if t.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let ws = words(t);
    if ws.is_empty() {
        return true; // only emoji or punctuation
    }
    let courtesy = ws.iter().filter(|w| COURTESY.contains(&w.as_str())).count();
    let filler = ws.iter().filter(|w| FILLER.contains(&w.as_str())).count();
    courtesy >= 1 && (courtesy + filler) * 2 >= ws.len() && courtesy * 4 >= ws.len()
}

fn trigrams(text: &str) -> HashSet<String> {
    let norm: String = words(text).join(" ");
    let chars: Vec<char> = format!("  {norm} ").chars().collect();
    chars.windows(3).map(|w| w.iter().collect()).collect()
}

/// Jaccard similarity between the trigram sets (0.0 to 1.0).
pub fn similarity(a: &str, b: &str) -> f64 {
    let (ta, tb) = (trigrams(a), trigrams(b));
    if ta.is_empty() && tb.is_empty() {
        return 1.0;
    }
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    inter / union
}

pub const NEAR_DUPLICATE: f64 = 0.85;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn courtesy_examples() {
        for s in [
            "Obrigado!",
            "Valeu, até mais!",
            "Perfeito, combinado. Abraço!",
            "Thanks so much, sounds good!",
            "Disponha! Estamos à disposição.",
            "🙏",
            "Gracias, hasta luego",
        ] {
            assert!(is_courtesy(s, false), "{s}");
        }
        for s in [
            "Obrigado! Qual o formato do payload?",
            "Perfeito, o campo é order_id e o retry é 3",
            "Combinado: webhook em JSON, assinatura HMAC no header X-Sig",
            "Segue o contrato revisado com as alterações na cláusula quatro e cinco",
            "ok",
        ] {
            let expected = s == "ok";
            assert_eq!(is_courtesy(s, false), expected, "{s}");
        }
        assert!(!is_courtesy("Obrigado", true));
    }

    #[test]
    fn similarity_works() {
        assert!(similarity("Can you send me the file?", "can you send me the file") > 0.9);
        assert!(similarity("Can you send me the file?", "The webhook uses JSON with HMAC") < 0.3);
    }
}
