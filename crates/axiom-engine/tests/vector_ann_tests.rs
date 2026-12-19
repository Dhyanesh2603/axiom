use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_index::DistanceMetric;
use axiom_storage::MemVfs;

fn id(label: &str) -> Identity {
    Identity::from_label(label)
}
fn aid(label: &str) -> AssertionId {
    AssertionId::from_label(label)
}
fn kind(label: &str) -> KindId {
    KindId::from_label(label)
}
fn role(label: &str) -> RoleId {
    RoleId::from_label(label)
}

#[test]
fn frame_aware_vector_ann_respects_branches_supersessions_pins_and_seal() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m52-vec"));
    let k_emb = kind("doc:embedding");
    let r_sub = role("subject");
    let r_vec = role("vec");
    let actor = id("actor:ml");
    let main;
    let draft = FrameId::from_label("frame:draft");
    let pinned = FrameId::from_label("frame:pinned");

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();

        let docs = [
            ("doc:rust", vec![1.0f32, 0.0, 0.0, 0.0]),
            ("doc:db", vec![0.9, 0.1, 0.0, 0.0]),
            ("doc:music", vec![0.0, 0.0, 1.0, 0.0]),
            ("doc:art", vec![0.0, 0.0, 0.9, 0.1]),
        ];
        for (i, (label, vec)) in docs.into_iter().enumerate() {
            let ts = engine.clock().tick(10 + i as u64);
            engine
                .append(
                    main,
                    Assertion::builder(aid(label), k_emb, AssertionOp::Assert, ts, actor)
                        .bind(r_sub, Atom::reference(id(label)))
                        .bind(r_vec, Atom::vec_f32(vec))
                        .build()
                        .unwrap(),
                )
                .unwrap();
        }

        // Pin historical state on Main before branch modification.
        engine.pin(main, pinned, None, None).unwrap();
        engine.fork(main, draft).unwrap();

        // On draft, supersede doc:music's embedding to align with [1,0,0,0]!
        let ts_upd = engine.clock().tick(50);
        engine
            .append(
                draft,
                Assertion::builder(
                    aid("doc:music-v2"),
                    k_emb,
                    AssertionOp::Assert,
                    ts_upd,
                    actor,
                )
                .bind(r_sub, Atom::reference(id("doc:music")))
                .bind(r_vec, Atom::vec_f32(vec![0.98, 0.02, 0.0, 0.0]))
                .supersede(aid("doc:music"))
                .build()
                .unwrap(),
            )
            .unwrap();

        // Cosine search on Main: top-2 are doc:rust and doc:db.
        let main_top = engine
            .project_nearest(
                main,
                k_emb,
                r_vec,
                &[1.0, 0.0, 0.0, 0.0],
                2,
                DistanceMetric::Cosine,
            )
            .unwrap();
        assert_eq!(main_top.len(), 2);
        assert_eq!(main_top[0].entity, Some(id("doc:rust")));
        assert_eq!(main_top[1].entity, Some(id("doc:db")));

        // Cosine search on draft: top-2 are doc:rust and doc:music (v2)!
        let draft_top = engine
            .project_nearest(
                draft,
                k_emb,
                r_vec,
                &[1.0, 0.0, 0.0, 0.0],
                2,
                DistanceMetric::Cosine,
            )
            .unwrap();
        assert_eq!(draft_top[0].entity, Some(id("doc:rust")));
        assert_eq!(draft_top[1].entity, Some(id("doc:music")));

        // Euclidean search on pinned matches historical Main.
        let pin_top = engine
            .project_nearest(
                pinned,
                k_emb,
                r_vec,
                &[0.0, 0.0, 1.0, 0.0],
                1,
                DistanceMetric::Euclidean,
            )
            .unwrap();
        assert_eq!(pin_top[0].entity, Some(id("doc:music")));
        assert!(pin_top[0].score < 1e-5);

        engine.seal_segment().unwrap();
    }

    // Reopen after .axseg v2 seal: VectorIndex rebuilds identically!
    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    let draft_top = reopened
        .project_nearest(
            draft,
            k_emb,
            r_vec,
            &[1.0, 0.0, 0.0, 0.0],
            2,
            DistanceMetric::Cosine,
        )
        .unwrap();
    assert_eq!(draft_top[0].entity, Some(id("doc:rust")));
    assert_eq!(draft_top[1].entity, Some(id("doc:music")));
    let main_top = reopened
        .project_nearest(
            main,
            k_emb,
            r_vec,
            &[1.0, 0.0, 0.0, 0.0],
            2,
            DistanceMetric::Cosine,
        )
        .unwrap();
    assert_eq!(main_top[1].entity, Some(id("doc:db")));
}
