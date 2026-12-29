//! Позвали ассистента или говорят о нём: «Джарвис, включи свет» и «у Джарвиса глючит звук».
//! Распознаватель слова слышит имя и там и там, поэтому решают звук до имени и текст фразы.
use crate::audio::MIC_RATE;
use crate::fastcmd::{NAME_SURE, edit_distance, has_name, name_like, norm_text};

const FRAME: usize = MIC_RATE as usize / 50;
/// Ближе этого к срабатыванию — само имя.
const NAME_FRAMES: usize = 50;
/// Такая пауза отделяет имя от сказанного раньше: дальше начинается новая фраза.
const PAUSE_FRAMES: usize = 23;
/// Столько речи перед именем — уже фраза, а не «эй».
const SPEECH_FRAMES: usize = 12;

/// Имя прозвучало внутри фразы: сколько отсчётов с конца записи занимает эта фраза.
/// `None` — перед именем была пауза или слышен только фон заметно тише голоса.
pub fn phrase_before(preroll: &[i16]) -> Option<usize> {
    let rms: Vec<f64> = preroll
        .rchunks(FRAME)
        .filter(|f| f.len() == FRAME)
        .map(|f| (f.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / FRAME as f64).sqrt())
        .collect(); // rms[0] — последний кадр
    if rms.len() <= NAME_FRAMES {
        return None;
    }
    let share = |frames: &[f64], part: usize| {
        let mut sorted = frames.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[(sorted.len() * part / 10).min(sorted.len() - 1)]
    };
    let (floor, voice) = (share(&rms, 1), share(&rms[..NAME_FRAMES], 9));
    // Тише пятой части голоса — фон, даже если это чужая речь из телевизора.
    let speech = (floor * 2.2).max(floor + 90.0).clamp(voice * 0.2, voice * 0.5);
    let (mut run, mut spoken, mut end) = (0, 0, rms.len());
    for (i, level) in rms.iter().enumerate().skip(NAME_FRAMES * 7 / 10) {
        if *level > speech {
            run = 0;
            spoken += usize::from(i >= NAME_FRAMES);
        } else {
            run += 1;
            if run == PAUSE_FRAMES {
                end = i + 1 - run;
                break;
            }
        }
    }
    (spoken >= SPEECH_FRAMES).then(|| ((end + 3) * FRAME).min(preroll.len()))
}

/// О ком фраза с именем.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// Зовут: «Джарвис, …», «включи свет, Джарвис».
    Called,
    /// Говорят о нём: «у Джарвиса», «Джарвис опять тупит».
    About,
    /// По тексту не понять — пусть решает модель, она слышит интонацию.
    Unclear,
}

/// С этих слов обращение только начинается: имя после них всё ещё первое.
const LEAD: &[&str] = &[
    "эй", "ей", "слушай", "послушай", "слышь", "так", "ну", "а", "и", "о", "ой", "ок", "окей", "привет", "алло",
    "хорошо", "спасибо", "да", "нет", "ладно", "пожалуйста", "стоп", "добрый", "доброе", "день", "вечер", "утро",
];
/// Предлоги: после них имя — не обращение, даже если расшифровка потеряла падеж.
const PREPOSITIONS: &[&str] = &["про", "о", "об", "обо", "у", "с", "со", "к", "ко", "от", "для", "без", "через"];
const POINTERS: &[&str] = &[
    "как", "типа", "будто", "словно", "чем", "этот", "наш", "ваш", "мой", "твой", "тот", "настоящий", "новый", "старый",
    "персонаж", "робот", "бот", "ассистент", "помощник", "дворецкий", "зовут", "звали", "называется", "назвали",
];
/// «Джарвис говорит»: к самому Джарвису обращаются на «ты», и глагол был бы другим.
const NOW: &[&str] = &[
    "говорит", "отвечает", "умеет", "понимает", "слышит", "тупит", "глючит", "реагирует", "управляет", "отзывается",
    "откликается", "молчит", "знает", "ошибается", "спрашивает", "болтает", "разговаривает", "срабатывает", "путает",
    "лагает", "виснет", "бесит", "помогает",
];
/// «Включил свет?» можно спросить и у него, поэтому прошедшее время считается только внутри фразы.
const PAST: &[&str] = &[
    "сказал", "говорил", "ответил", "отвечал", "включил", "выключил", "поставил", "сделал", "понял", "услышал",
    "слышал", "решил", "подумал", "завис", "тупил", "глючил", "управлял", "помогал", "помог", "реагировал",
    "отреагировал", "сработал", "написал", "показал", "рассказал", "спросил", "предложил", "нашел", "начал",
    "перестал", "стал", "молчал", "замолчал", "ошибся", "перепутал", "работал", "появился",
];
const FILLERS: &[&str] = &[
    "не", "уже", "опять", "снова", "тоже", "всегда", "вообще", "сам", "просто", "постоянно", "иногда", "вчера",
    "сегодня", "сейчас", "мне", "нам", "ему", "ей", "часто", "плохо", "хорошо", "все", "еще", "то",
];
const YOU: &[&str] = &["ты", "тебя", "тебе", "тобой"];
const REQUESTS: &[&str] = &[
    "включи", "включай", "выключи", "выключай", "поставь", "сделай", "скажи", "расскажи", "подскажи", "покажи",
    "найди", "напомни", "открой", "закрой", "останови", "переключи", "перемотай", "добавь", "запусти", "убавь",
    "прибавь", "ответь", "помоги", "переведи", "посчитай", "позвони", "напиши", "отправь", "проверь", "посмотри",
    "повтори", "продолжи", "продолжай", "давай", "спой", "сыграй", "запомни", "забудь", "отмени", "подключи",
    "отключи", "стоп", "хватит", "замолчи", "помолчи", "тихо", "тише", "громче", "дальше", "следующий", "пауза",
];

/// С этих слов после имени начинается вопрос.
const QUESTIONS: &[&str] = &[
    "что", "кто", "как", "какой", "какая", "какое", "какие", "сколько", "где", "когда", "куда", "откуда", "почему",
    "зачем", "чей", "который", "можешь", "можно", "есть", "будет", "это", "из",
];

enum Form {
    /// «Джарвис»: так и зовут, и рассказывают.
    Plain,
    /// «Джарвиса», «Джарвису»: так не зовут.
    Other,
}

fn form(word: &str, name: &str, jarvis: bool) -> Option<Form> {
    let is_name = |w: &str| w == name || jarvis && NAME_SURE.iter().any(|s| w.contains(s)) && w.ends_with(['с', 'з', 's']);
    if is_name(word) {
        return Some(Form::Plain);
    }
    let stem = name.strip_suffix(['а', 'я']);
    let endings: &[&str] = if stem.is_some() {
        &["ы", "и", "е", "у", "ю", "ой", "ей", "ою"]
    } else {
        &["а", "у", "ом", "е", "ы", "ов", "ам", "ами", "ах"]
    };
    endings
        .iter()
        .filter_map(|end| word.strip_suffix(end))
        .any(|w| stem.map_or_else(|| is_name(w), |stem| w == stem))
        .then_some(Form::Other)
}

/// Есть ли в тексте имя, в любом падеже.
pub fn named(text: &str, phrase: &str) -> bool {
    let (text, name) = (norm_text(text), norm_text(phrase));
    let jarvis = name == norm_text(crate::wake_profiles::DEFAULT_PHRASE);
    name.contains(' ') || text.split_whitespace().any(|w| form(w, &name, jarvis).is_some())
}

/// Есть ли имя в расшифровке, пусть и с ошибкой: «насть», «на стя», «Nastya». Спорное считаем именем:
/// ответить телевизору не так обидно, как промолчать хозяину.
pub fn heard(text: &str, phrase: &str) -> bool {
    let (text, name) = (norm_text(text), norm_text(phrase));
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if name == norm_text(crate::wake_profiles::DEFAULT_PHRASE) {
        // Прогноз погоды по телевизору — частая причина срабатывания.
        words.retain(|w| !matches!(*w, "жара" | "жары" | "жаре" | "жару" | "жарой")
            && !["жарк", "жарит", "жарю", "жарен"].iter().any(|hot| w.starts_with(hot))
            && (*w == "дарвин" || !w.starts_with("дарвин")));
        let call = after_lead(&words);
        // «Чар вис»: встроенная модель пишет имя и двумя словами.
        let split = call.windows(2).take(2)
            .any(|w| matches!(w[1], "вис" | "вес" | "виз" | "бис" | "vis" | "wis") && name_like(&w.concat()));
        return split || has_name(&words.join(" ")) || has_name(&call.join(" "));
    }
    let parts = name.split_whitespace().count();
    let whole = name.replace(' ', "");
    // Ошибки считаем по самому имени, без «окей»: иначе «новый компьютер» сойдёт за «Окей, компьютер».
    let names: Vec<&str> = name.split_whitespace().collect();
    let bare = after_lead(&names);
    let bare_name = if bare.is_empty() { whole.clone() } else { bare.concat() };
    let slack = match bare_name.chars().count() {
        0..=3 => 0,
        4..=6 => 1,
        7..=9 => 2,
        _ => 3,
    };
    // Имя могли записать другими буквами: «Фрайдей» и «Friday». Тогда сравниваем звучание и согласные.
    let letters = |s: &str| (s.chars().any(|c| ('а'..='я').contains(&c)), s.chars().any(|c| c.is_ascii_alphabetic()));
    let (sounds, bones) = (latin(&whole), consonants(&latin(&whole)));
    let like = |said: &str| {
        if letters(said) == letters(&whole) {
            return edit_distance(said, &whole) <= slack;
        }
        let said = latin(said);
        edit_distance(&said, &sounds) <= slack + 1 || bones.len() > 1 && consonants(&said) == bones
    };
    // «Эй» и «окей» из имени расшифровка часто теряет. Остаток ищем только в начале: «друг» бывает и в разговоре.
    if !bare.is_empty() && bare.len() < parts {
        let call = after_lead(&words);
        let slack = bare_name.chars().count().saturating_sub(4) / 3;
        if call.get(..bare.len()).is_some_and(|said| edit_distance(&said.concat(), &bare_name) <= slack) {
            return true;
        }
    }
    (parts.saturating_sub(1).max(1)..=parts + 1).any(|size| {
        words.windows(size).map(<[&str]>::concat).any(|said| {
            // Разорванное имя («на стя») должно сойтись целиком, иначе именем станет «на сто».
            if size > parts { said == whole || latin(&said) == sounds } else { like(&said) }
        })
    })
}

/// Слова после «эй», «слушай», «окей».
fn after_lead<'a, 'b>(words: &'a [&'b str]) -> &'a [&'b str] {
    let lead = |w: &&str| LEAD.contains(w) || matches!(*w, "хей" | "хай" | "hey" | "hi" | "ok" | "okay");
    &words[words.iter().take_while(|w| lead(w)).count()..]
}

fn consonants(sounds: &str) -> String {
    sounds.chars().filter(|c| !"aeiouy".contains(*c)).collect()
}

/// Как слово звучит, латиницей.
fn latin(word: &str) -> String {
    const LETTERS: [&str; 32] = [
        "a", "b", "v", "g", "d", "e", "zh", "z", "i", "y", "k", "l", "m", "n", "o", "p", "r", "s", "t", "u", "f", "h", "ts",
        "ch", "sh", "sh", "", "y", "", "e", "yu", "ya",
    ];
    let word = word.replace("дж", "j").replace("ch", "ч").replace("ph", "f")
        .replace("ce", "se").replace("ci", "si").replace("cy", "sy");
    word.chars().fold(String::new(), |mut out, c| {
        match (c as usize).checked_sub('а' as usize).and_then(|i| LETTERS.get(i)) {
            Some(sound) => out.push_str(sound),
            None => match c {
                'c' | 'q' => out.push('k'),
                'x' => out.push_str("ks"),
                'w' => out.push('v'),
                _ => out.push(c),
            },
        }
        out
    })
}

/// Зовут ассистента с именем `phrase` или говорят о нём. Ошибиться в сторону «зовут» не страшно:
/// `About` — только когда иначе прочитать фразу нельзя.
pub fn said(text: &str, phrase: &str) -> Said {
    let (text, name) = (norm_text(text), norm_text(phrase));
    if name.is_empty() || name.contains(' ') {
        return Said::Unclear;
    }
    let jarvis = name == norm_text(crate::wake_profiles::DEFAULT_PHRASE);
    let words: Vec<&str> = text.split_whitespace().collect();
    let names: Vec<(usize, Form)> =
        words.iter().enumerate().filter_map(|(i, w)| form(w, &name, jarvis).map(|f| (i, f))).collect();
    let Some(&(last, _)) = names.last() else { return Said::Unclear };
    let you = words.iter().any(|w| YOU.contains(w));
    let start = words.iter().position(|w| !LEAD.contains(w)).unwrap_or(0);
    let (mut called, mut about) = (false, false);
    for (i, form) in names {
        // Перед именем только «эй», «слушай» — или вообще ничего.
        let first = i <= start;
        let before = i.checked_sub(1).map_or("", |i| words[i]);
        let next = words[i + 1..].iter().position(|w| !FILLERS.contains(w)).map_or(words.len(), |skip| i + 1 + skip);
        let verb = words.get(next).copied().unwrap_or("");
        let asks = words.get(next + 1) == Some(&"ли");
        match form {
            // «Джарвис, а включи» расшифровка иногда пишет как «Джарвиса включи».
            Form::Other if first => {}
            Form::Other => about = true,
            Form::Plain if PREPOSITIONS.contains(&before) => about = true,
            // «Включи свет, Джарвис».
            Form::Plain if i + 1 == words.len() && REQUESTS.contains(&words[start]) => called = true,
            Form::Plain if you || asks => called |= first,
            Form::Plain if NOW.contains(&verb) || !first && (PAST.contains(&verb) || POINTERS.contains(&before)) => about = true,
            // «Мы тут думали, Джарвис, включи музыку».
            Form::Plain if words[i + 1..].iter().take(2).any(|w| REQUESTS.contains(w)) => called = true,
            // «Джарвис», «Джарвис, погода» или вопрос. «Джарвис вчера такое учудил» пусть рассудит модель.
            Form::Plain => {
                called |= first && (words.len() <= i + 3 || words[next..].iter().take(2).any(|w| QUESTIONS.contains(w))
                    || words[i + 1..].iter().any(|w| REQUESTS.contains(w)));
            }
        }
    }
    if called {
        Said::Called
    } else if about && !words[last + 1..].iter().any(|w| REQUESTS.contains(w)) {
        Said::About
    } else {
        Said::Unclear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_found_in_any_form() {
        for text in ["Джарвис, какая погода", "спроси у Джарвиса", "ну джарвиз включи"] {
            assert!(named(text, "Джарвис"), "{text}");
        }
        for text in ["а Серёжа что сказал?", "сервис закрыт", ""] {
            assert!(!named(text, "Джарвис"), "{text}");
        }
        assert!(named("спроси Алису", "Алиса") && !named("алиса", "Пятница"));
        assert!(named("что угодно", "Эй друг"), "имя из двух слов в тексте не ищем");
    }

    #[test]
    fn misspelled_name_is_still_the_name() {
        for (text, phrase) in [
            ("Настя, включи свет", "Настя"), ("Насть, а сколько времени?", "Настя"), ("На стя, включи свет", "Настя"),
            ("Включи свет, Настя", "Настя"), ("Nastya, turn on the light", "Настя"), ("Alexa, привет", "Алекса"),
            ("Joy, погода", "Джой"), ("Фрайдей, включи свет", "Friday"), ("Чарлис, включи свет", "Джарвис"),
            ("Jarvis, turn on the light", "Джарвис"), ("Дарвис.", "Джарвис"), ("Эй, друг, привет", "Эй друг"),
            ("Окей, компьютор, привет", "Окей компьютер"), ("Пятницу позови", "Пятница"),
            ("OK, компьютер, включи свет", "Окей компьютер"), ("Hey, друг", "Эй друг"), ("Фридей, погода", "Friday"),
            ("Кортана, привет", "Cortana"), ("Cortana", "Кортана"), ("Макс, свет", "Max"), ("Чаппи, привет", "Chappie"),
            ("Вейдер, выключи", "Vader"), ("Майк, включи свет", "Mike"), ("Джо, привет", "Joe"), ("Элис, погода", "Alice"),
            ("Жарови, включи свет", "Джарвис"), ("Джарвис, жарко сегодня?", "Джарвис"),
            ("Чар вис, включи свет", "Джарвис"), ("Ну так, Джарис, включи свет", "Джарвис"), ("Дарвин, включи свет", "Джарвис"),
            ("Компьютер, включи свет", "Окей компьютер"), ("Друг, включи свет", "Эй друг"), ("Ну, друг, привет", "Эй друг"),
        ] {
            assert!(heard(text, phrase), "{text} / {phrase}");
        }
        for (text, phrase) in [
            ("Часть вторая, на стене висит портрет", "Настя"), ("Он пришёл домой в восемь вечера", "Настя"),
            ("Настоящий детектив", "Настя"), ("Наступило утро", "Настя"), ("The next morning", "Настя"),
            ("Добрый вечер, в эфире новости", "Джарвис"), ("Сервис закрыт", "Алекса"), ("Он ушёл домой", "Friday"),
            ("Старый друг лучше новых двух", "Эй друг"), ("", "Настя"), ("...", "Настя"), ("", ""),
            ("Это на сто процентов правда", "Настя"), ("Нас ты не обманешь", "Настя"), ("Алексей пришёл домой", "Алекса"),
            ("Он придёт завтра", "Friday"), ("Приди домой", "Friday"), ("Фредди любит фрукты", "Friday"),
            ("Мама мыла раму", "Max"), ("Да", "Я"), ("Жара в Москве продлится до выходных", "Джарвис"),
            ("Сегодня жарко", "Джарвис"), ("Теория Дарвина", "Джарвис"), ("Удар в штангу", "Джарвис"),
            ("Дар вашей семье", "Джарвис"), ("Вдруг пошёл дождь", "Эй друг"), ("Купили новый компьютер", "Окей компьютер"),
        ] {
            assert!(!heard(text, phrase), "{text} / {phrase}");
        }
    }

    #[test]
    fn calls_are_never_taken_for_talk_about_him() {
        for text in [
            "Джарвис", "Джарвис!", "Эй, Джарвис", "Джарвис, включи свет", "Слушай, Джарвис, сколько времени?",
            "Включи свет, Джарвис", "Выключи это, Джарвис", "Спасибо, Джарвис", "Ну что, Джарвис",
            "Джарвис, который час?", "Джарвис, это что за песня?", "Джарвис, из какого фильма эта музыка?",
            "Джарвис, включил свет?", "Джарвис, ты меня понял?", "Джарвис, может, включишь музыку?",
            "Джарвис, будет завтра дождь?", "Джарвис, работает ли метро?", "Джарвис, говорит ли он по-русски?",
            "Джарвис, расскажи про Джарвиса из «Железного человека»", "Джарвиса включи свет",
            "Мы тут про Джарвиса говорили. Джарвис, включи музыку", "Кто это, Джарвис?", "Как тебя зовут, Джарвис?",
            "Про Джарвиса расскажи", "Сделай потише, Джарвис", "Jarvis, turn on the light",
            "какая завтра погода", "",
        ] {
            assert_ne!(said(text, "Джарвис"), Said::About, "{text}");
        }
        for text in ["Джарвис, включи свет", "Эй, Джарвис", "Включи свет, Джарвис", "Джарвис, расскажи про Джарвиса",
            "Джарвис", "Джарвис, эээ", "Джарвис, погода", "Джарвис, а который сейчас час?", "Джарвис, ты меня слышишь вообще?",
            "Мы тут думали, Джарвис, включи музыку", "Джарвис, пожалуйста, ещё раз повтори"] {
            assert_eq!(said(text, "Джарвис"), Said::Called, "{text}");
        }
    }

    #[test]
    fn talk_about_him_is_not_a_call() {
        for text in [
            "Я тебе говорю, Джарвиса надо перенастроить", "Она спросила у Джарвиса, какая погода",
            "Я вчера полдня болтал с Джарвисом про музыку", "Мне кажется, Джарвис опять не понял, что я сказал",
            "Джарвис говорит, что завтра дождь", "Джарвис опять тупит", "Джарвис не слышит",
            "Это как Джарвис в «Железном человеке»", "Наш Джарвис умеет ставить музыку", "Колонку зовут Джарвис",
            "Посмотрел обзор про Джарвис", "Я сказал Джарвису включить свет", "Вчера Джарвис сам включил музыку",
            "Скажи ему, что у Джарвиса глючит звук", "У Джарвиса спроси погоду",
        ] {
            assert_eq!(said(text, "Джарвис"), Said::About, "{text}");
        }
    }

    #[test]
    fn unsure_phrases_are_left_to_the_model() {
        for text in ["А у нас дома теперь есть Джарвис", "Вчера смотрели фильм, там Джарвис такой умный", "Кто такой Джарвис?",
            "Джарвис вчера такое учудил", "Джарвис, свет на кухне пожалуйста"] {
            assert_eq!(said(text, "Джарвис"), Said::Unclear, "{text}");
        }
    }

    #[test]
    fn other_names_work_too() {
        assert_eq!(said("Алиса, включи свет", "Алиса"), Said::Called);
        assert_eq!(said("Я вчера Алису настраивал", "Алиса"), Said::About);
        assert_eq!(said("Спроси у Алисы", "Алиса"), Said::About);
        assert_eq!(said("Сегодня пятница", "Пятница"), Said::Unclear);
        assert_eq!(said("Окей компьютер, привет", "Окей компьютер"), Said::Unclear);
    }

    /// Куски: сколько кадров по 20 мс и насколько громко.
    fn sound(parts: &[(usize, i16)]) -> Vec<i16> {
        let mut seed = 7u32;
        parts.iter().flat_map(|&(frames, level)| std::iter::repeat_n(level, frames * FRAME)).map(|level| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (seed >> 16) as i32 % 201 - 100;
            (i32::from(level) * noise / 100 + noise / 5) as i16
        }).collect()
    }

    #[test]
    fn pause_before_the_name_means_a_new_phrase() {
        // Тишина или разговор, пауза 0,6 с, имя.
        assert_eq!(phrase_before(&sound(&[(110, 0), (40, 6000)])), None);
        assert_eq!(phrase_before(&sound(&[(80, 6000), (30, 0), (40, 6000)])), None);
        // Телевизор вдалеке: говорит без пауз, но намного тише человека.
        assert_eq!(phrase_before(&sound(&[(110, 600), (40, 6000)])), None);
        // «Эй, Джарвис».
        assert_eq!(phrase_before(&sound(&[(95, 0), (10, 6000), (5, 0), (40, 6000)])), None);
        assert_eq!(phrase_before(&[]), None);
    }

    #[test]
    fn name_inside_a_phrase_takes_the_whole_phrase() {
        // «Я вчера настраивал [вдох] Джарвиса»: фраза 1,2 с, перед ней тишина.
        let tail = phrase_before(&sound(&[(42, 0), (60, 6000), (8, 0), (40, 6000)])).unwrap();
        assert!((108 * FRAME..=114 * FRAME).contains(&tail), "{}", tail / FRAME);
        // Говорили без остановки все три секунды.
        let clip = sound(&[(150, 6000)]);
        assert_eq!(phrase_before(&clip), Some(clip.len()));
    }
}
