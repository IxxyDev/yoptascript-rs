//! Measure bridge retention with:
//! `cargo test -p yps-vm --test bridge_retention -- --ignored --nocapture`

use yps_lexer::{Lexer, SourceFile};
use yps_parser::Parser;
use yps_vm::{Vm, compile_program};

#[test]
#[ignore = "diagnostic: reports VM allocations after cycle collection"]
fn measure_bridge_retention() {
    for (kind, factory, evaluate) in [
        ("callback", "йопта создать(н) { гыы данные = [н + 1, н + 2]; отвечаю () => данные[0]; }", "экземпляр()"),
        (
            "generator",
            "пиздюли создать(н) { гыы данные = [н + 1, н + 2]; поебалу данные[0]; поебалу данные[1]; }",
            "экземпляр.следующий().значение",
        ),
    ] {
        for size in [1000, 4000, 16000] {
            let expected = size * (size + 1) / 2;
            let [control, crossing] = ["ноль", "экземпляр"].map(|stored| {
                count_after_gc(format!(
                    r#"{factory}
                    гыы м = Карта();
                    гыы сумма = 0;
                    го (гыы и = 0; и < {size}; и++) {{
                        гыы экземпляр = создать(и);
                        сумма += {evaluate};
                        м.поставить(0, {stored});
                        м.удалить(0);
                    }}
                    вилкойвглаз (сумма !== {expected} || м.размер !== 0) {{
                        кидай "неверный результат измерения";
                    }}"#
                ))
            });
            println!("{kind:9} {size:5} iterations: {control:5} control, {crossing:5} crossing");
        }
    }
}

fn count_after_gc(src: String) -> usize {
    // The bridge's caches are thread-local, so each sample needs a fresh thread.
    std::thread::spawn(move || {
        let source = SourceFile::new("<bridge retention>".into(), src);
        let (tokens, diagnostics) = Lexer::new(&source).tokenize();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let (program, diagnostics) = Parser::new(&tokens, &source).parse_program();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut vm = Vm::new();
        vm.run(compile_program(&program).unwrap()).unwrap();
        vm.collect_cycles();
        vm.live_objects()
    })
    .join()
    .unwrap()
}
