//! The numbers the fixtures are made of.

use bc_harness::sample_media::DotNetRandom;

/// Taken from .NET itself: `[Random]::new(seed).NextDouble()`, three times each.
#[test]
fn the_generator_is_dot_nets_number_for_number() {
    let expected: [(i32, [f64; 3]); 4] = [
        (
            1,
            [
                0.24866858415709278,
                0.11074397718102856,
                0.46701067987224587,
            ],
        ),
        (
            7,
            [0.38322046929189024, 0.8712556827213874, 0.6609386227377405],
        ),
        (
            8,
            [0.9056457834810232, 0.16467430031144725, 0.3599266132153229],
        ),
        (
            22,
            [0.219600182128884, 0.27253494657228466, 0.145758479901477],
        ),
    ];

    for (seed, values) in expected {
        let mut random = DotNetRandom::new(seed);

        for value in values {
            assert_eq!(random.next_double(), value, "seed {seed}");
        }
    }
}
