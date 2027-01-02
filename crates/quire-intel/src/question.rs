// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_index::tokenize::{fold_str, is_stopword, stem};
use unicode_segmentation::UnicodeSegmentation;

const GERMAN: &str = "aber als am an auch auf aus bei beim bin bis bist da dann das dass dein deine dem den der des dich die dies diese dieser dieses \
    dir doch du durch ein eine einem einen einer eines er es etwas euch fur gab gegen geht gibt hab habe haben hast hat hatte hatten \
    ich ihm ihn ihr ihre im in ins ist ja jede jeder jedes kann kannst kein keine konnen konnte mal man mein meine meinem meinen \
    meiner mich mir mit mochte muss mussen musst nach nicht noch nun nur ob oder ohne schon sehr sein seine sich sie sind so soll \
    sollen sollte sollten uber um und uns unser unsere unter viel viele vom von vor wann war waren warum was welche welchem welchen \
    welcher welches wem wen wenn wer werde werden weshalb wie wieso wieviel wieviele will wir wird wo wofur woher wohin womit worden \
    wurde wurden zu zum zur";
const FRENCH: &str = "a ai as au aux avec avez avons ce ces cet cette ceux combien comment dans de des dois doit donc du elle elles en es est et etaient \
    etait etre eu fait fallait faut il ils j je l la le les lesquelles lesquels leur leurs lui m ma mais me mes moi mon n ne nos notre \
    nous on ont ou par pas pendant peut peux plus pour pourquoi puis qu quand que quel quelle quelles quels qui quoi s sa sans se ses \
    si son sont sous suis sur t ta te tes toi ton tu un une va vais vos votre vous y";
const SPANISH: &str = "a adonde al como con cual cuales cuando cuanta cuantas cuanto cuantos de debe debo del desde donde durante el ella ellas ellos en \
    era es esa ese eso esta estaba estan este esto estoy fue fueron ha habia hace hacer han hasta hay he la las le les lo los mas me \
    mi mis muy necesito no nos nosotros nuestra nuestro o para pero por porque puede puedo que quien quienes se sin sobre son soy su \
    sus te tengo tiene tu tus un una unas uno unos y ya yo";
const ITALIAN: &str = "a ai al alla alle anche c che chi ci come con cosa cui da dal dalla de degli dei del della delle deve devo di dove e era erano fa \
    fare gli ha hanno ho i il in io l la le lei li lo loro lui ma mi mia mie miei mio nei nel nella no noi non nostra nostro o per \
    perche piu posso puo qual quale quali quando quanta quante quanti quanto questa questo se sei si siamo sono sta stato su sua sul \
    sulla suo ti tra tu tuo un una uno va vi voi";
const PORTUGUESE: &str = "a ao aos as com como da das de deve devo do dos e ela elas ele eles em era eram essa esse esta estao estava este eu fazer foi \
    foram ha isso isto ja lhe mais mas me meu meus minha minhas muito na nao nas no nos nossa nosso num numa o onde os ou para pela \
    pelo pode por porque posso preciso quais qual quando quanta quantas quanto quantos que quem sao se sem ser seu sou sua tem tenho \
    ter teu tua um uma voce";
const DUTCH: &str = "aan al als ben bij dan dat de deze die dit doe doen door dus een en er ga gaat geen geweest haar had heb hebben heeft hem het hij \
    hoe hoeveel hun ik in is ja je jij jouw kan kon kun kunnen maar me mee met mij mijn moest moet moeten mogen na naar niet nog nu of \
    om omdat ons onze ook op over te tegen toch toen tot u uit uw van veel voor waar waarmee waarom wanneer waren was wat we wel welk \
    welke werd wie wij wil worden wordt zal ze zich zij zijn zo zonder zou";

const LANGUAGES: [&str; 6] = [GERMAN, FRENCH, SPANISH, ITALIAN, PORTUGUESE, DUTCH];
const ENGLISH_BESIDE_THE_STOPWORDS: &str = "did many much should";

fn language_of(question: &str) -> &'static str {
    let words: Vec<String> = question.unicode_words().map(fold_str).collect();
    let in_english = words.iter().filter(|word| is_stopword(word)).count();
    let hits = |language: &str| words.iter().filter(|word| language.split_whitespace().any(|known| known == *word)).count();
    LANGUAGES
        .into_iter()
        .map(|language| (hits(language), language))
        .filter(|(hits, _)| *hits > in_english)
        .max_by_key(|(hits, _)| *hits)
        .map_or(ENGLISH_BESIDE_THE_STOPWORDS, |(_, language)| language)
}

pub(crate) fn subject_of(question: &str, asked: Vec<(String, f32)>) -> Vec<(String, f32)> {
    let language = language_of(question);
    let (shape, subject): (Vec<_>, Vec<_>) =
        asked.into_iter().partition(|(word, _)| language.split_whitespace().any(|known| stem(known) == *word));
    if subject.is_empty() { shape } else { subject }
}

#[cfg(test)]
mod tests {
    use quire_index::tokenize::content_tokens;

    use super::*;

    fn subject(question: &str) -> Vec<String> {
        subject_of(question, content_tokens(question).map(|word| (word, 1.0)).collect()).into_iter().map(|(word, _)| word).collect()
    }

    #[test]
    fn only_the_subject_of_a_question_has_to_be_in_the_notes() {
        assert_eq!(subject("How much should the carpet cost?"), ["carpet", "cost"]);
        assert_eq!(subject("Wann soll ich die Tomaten pflanzen?"), ["tomaten", "pflanzen"]);
        assert_eq!(subject("Où est-ce que nous avons rangé les vélos ?"), ["range", "velo"]);
        assert_eq!(subject("¿Cuándo tengo que regar el jardín?"), ["regar", "jardin"]);
        assert_eq!(subject("Quando devo innaffiare il giardino?"), ["innaffiare", "giardino"]);
        assert_eq!(subject("Quando é que devo regar as plantas?"), ["regar", "planta"]);
        assert_eq!(subject("Wanneer moet ik de tomaten planten?"), ["tomaten", "planten"]);
    }

    #[test]
    fn a_word_of_another_language_keeps_its_meaning_in_an_english_question() {
        assert_eq!(subject("When did Stafford Beer die?"), ["stafford", "beer", "die"]);
    }

    #[test]
    fn a_question_without_a_subject_keeps_its_words() {
        assert_eq!(subject("should much"), ["should", "much"]);
    }
}
