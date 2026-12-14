use crate::MahoyoRuntime;
use orrery_core::{Engine, EngineError, FrameOutput, InputEvent, Language, SceneSnapshot};
use std::time::Duration;

// Seven dialogue beats per route. STCH uses the host's reserved texture aliases.
const NIGHT_MAIL: &str = "
_STCH(0,bg/starry_mansion,0,0,1000,255,0,,LT);
_MSAD($000000);
_STCH(1,char/aoko_01,650,1080,1000,255,2,,CB);
_MSAD($000001);
_STCH(2,char/alice_01,1300,1080,950,255,1,,CB);
_MSAD($000002);
_SELR(0,$000003); _SELR(1,$000004); _SELD(_D000,);
_GOTS(_D000,HILL,HOUSE);
_ZZ(HILL);
_FADS(0,300,0,1);
_STCC(-1);
_STCH(0,bg/moonlit_hill,0,0,1000,255,0,,LT);
_STCH(1,char/aoko_01,605,1080,1080,255,1,,CB);
_FADS(1,380);
_MSAD($000005);
_MSAD($000006);
_GOTO(DAWN);
_ZZ(HOUSE);
_FADS(0,300,0,1);
_STCC(1);
_STCH(2,char/alice_01,853,1080,1110,255,2,,CB);
_FADS(1,380);
_MSAD($000007);
_MSAD($000008);
_ZZ(DAWN);
_FADS(0,350,0,1);
_STCC(-1);
_STCH(0,bg/moonlit_hill,0,0,1000,255,0,,LT);
_STCH(2,char/alice_01,1020,1080,880,255,1,,CB);
_FADS(1,500);
_MSAD($000009);
_STCC(2);
_MSAD($000010);
_FADS(0,700,0,1);
";

// Simplified Chinese, Traditional Chinese, Japanese, English.
const LINES: [[&str; 4]; 11] = [
    [
        "午夜过后，山上的旧邮局亮起了第十三扇窗。",
        "午夜過後，山上的舊郵局亮起了第十三扇窗。",
        "真夜中を過ぎて、丘の上の古い郵便局に十三番目の窓が灯った。",
        "Just past midnight, a thirteenth window lit up in the old post office on the hill.",
    ],
    [
        "烬|最后一封。收件人写的是「昨晚的月亮」。",
        "燼|最後一封。收件人寫的是「昨晚的月亮」。",
        "燈|これで最後。宛先は「ゆうべのお月さま」だって。",
        "Ember|Last letter. It’s addressed to yesterday’s moon.",
    ],
    [
        "澪|信封还在滴水。你猜，它等我们从哪儿寄出去？",
        "澪|信封還在滴水。你猜，它等我們從哪兒寄出去？",
        "澪|封筒から水が滴ってる。どこから出してほしいのかな。",
        "Mio|The envelope’s still dripping. Where do you suppose it wants to be posted?",
    ],
    [
        "去山坡找月亮的倒影",
        "去山坡找月亮的倒影",
        "丘へ行って月の映る場所を探す",
        "Follow the moon’s reflection",
    ],
    [
        "敲一敲第十三扇窗",
        "敲一敲第十三扇窗",
        "十三番目の窓を叩く",
        "Knock on the thirteenth window",
    ],
    [
        "烬|别踩那滩水！你看，里面的月亮还缺了一角。",
        "燼|別踩那灘水！你看，裡面的月亮還缺了一角。",
        "燈|その水たまり、踏まないで！　中の月はまだ少し欠けてる。",
        "Ember|Mind the puddle! See that little bite missing from the moon in there?",
    ],
    [
        "信刚碰到水面，就有一尾银鱼把它衔走了。",
        "信剛碰到水面，就有一尾銀魚把它銜走了。",
        "手紙が水に触れたとたん、銀の魚がくわえていった。",
        "The moment the letter touched the water, a silver fish carried it away.",
    ],
    [
        "澪|玻璃上有潮汐。等浪退了，就把信塞进窗缝。",
        "澪|玻璃上有潮汐。等浪退了，就把信塞進窗縫。",
        "澪|窓ガラスにも潮の満ち引きがあるの。引いたら隙間に入れて。",
        "Mio|There’s a tide on the glass. Slip the letter through when it goes out.",
    ],
    [
        "窗里传来一声汽笛。小小的白帆，载着信驶进了夜色。",
        "窗裡傳來一聲汽笛。小小的白帆，載著信駛進了夜色。",
        "窓の奥で汽笛が鳴った。白い小さな帆が手紙を乗せ、夜へ滑り出す。",
        "A whistle sounded behind the pane. A tiny white sail took the letter out into the night.",
    ],
    [
        "澪|有回信了。它问，今晚的月亮圆了吗？",
        "澪|有回信了。它問，今晚的月亮圓了嗎？",
        "澪|返事が来たよ。今夜の月はもうまんまるですか、って。",
        "Mio|A reply already. It wants to know if tonight’s moon is full.",
    ],
    [
        "我把信纸折成一个圆，举到天上。刚刚好。",
        "我把信紙折成一個圓，舉到天上。剛剛好。",
        "便箋を丸く折って、空にかざした。ぴったりだった。",
        "I folded the paper into a circle and held it up to the sky. A perfect fit.",
    ],
];

pub(super) fn line(index: usize, language: Language) -> Option<&'static str> {
    let col = match language {
        Language::ZhHans => 0,
        Language::ZhHant => 1,
        Language::Ja => 2,
        Language::En => 3,
    };
    LINES.get(index).map(|line| line[col])
}

#[derive(Debug)]
pub struct DemoEngine(MahoyoRuntime);
impl DemoEngine {
    pub fn new(language: Language) -> Self {
        let statements = hunex_chs::source::parse(NIGHT_MAIL).expect("valid demo source");
        let compiled = hunex_chs::compile::compile(&statements, &[]).expect("valid demo commands");
        let script = compiled.program().lower().expect("valid demo bytecode");
        let mut vm = MahoyoRuntime::new("night_mail.chs".into(), script, language, None);
        vm.step(Duration::ZERO, &[]).expect("demo opening scene");
        Self(vm)
    }

    pub fn language(&self) -> Language {
        self.0.language()
    }
}

impl Engine for DemoEngine {
    fn step(&mut self, dt: Duration, events: &[InputEvent]) -> Result<FrameOutput, EngineError> {
        self.0.step(dt, events)
    }
    fn current_snapshot(&self) -> SceneSnapshot {
        self.0.current_snapshot()
    }
    fn save_state(&self) -> Result<Vec<u8>, EngineError> {
        self.0.save_state()
    }
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), EngineError> {
        self.0.load_state(bytes)
    }
}
