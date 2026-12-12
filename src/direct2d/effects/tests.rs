use super::super::tests::setup;
use super::*;

#[test]
fn all_registered_effects_round_trip_default_values_and_reject_unknown_properties() {
    let (_, d, _) = setup();
    for &(kind, _) in Kind::REGISTERED {
        assert_eq!(Kind::from_clsid(kind.clsid()), Ok(kind));
        let effect = d.create_effect(kind);
        assert!(kind.input_range().contains(&effect.input_count()));
        for i in 0..effect.property_count() {
            assert_eq!(
                effect.property_index(&effect.property_name(i).unwrap()),
                Some(i)
            );
            let value = effect.value(i).unwrap();
            effect.set_value(i, value).unwrap();
        }
        assert_eq!(
            effect.set_value(99, Value::Float(0.)),
            Err(Error::INVALID_PROPERTY)
        );
    }
    assert_eq!(
        Kind::from_clsid([0; 16]),
        Err(Error::EFFECT_IS_NOT_REGISTERED)
    );
    let blur = d.create_effect(Kind::GaussianBlur);
    let generation = blur.node().generation;
    assert_eq!(
        blur.set_value(0, Value::Float(f32::NAN)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(blur.node().generation, generation);
    assert!(matches!(blur.value(0), Ok(Value::Float(3.))));
}

#[test]
fn links_preserve_reachable_components_and_collect_unreachable_cycles() {
    let (_, d, _) = setup();
    let outside = d.create_effect(Kind::Premultiply);
    let a = d.create_effect(Kind::Opacity);
    let b = d.create_effect(Kind::ColorMatrix);
    a.set_input(0, Some(&Input::Effect(b.clone()))).unwrap();
    b.set_input(0, Some(&Input::Effect(a.clone()))).unwrap();
    assert_eq!(a.0.graph.order(a.0.id), Err(Error::CYCLIC_GRAPH));
    drop(b);
    let Some(Input::Effect(b)) = a.input(0) else {
        panic!()
    };
    assert_eq!(b.kind(), Kind::ColorMatrix);
    assert!(matches!(b.input(0), Some(Input::Effect(e)) if e.same_object(&a)));
    drop(a);
    drop(b);
    assert_eq!(outside.0.graph.nodes.borrow().len(), 1);
    let graph = Rc::downgrade(&outside.0.graph);
    drop(outside);
    assert!(graph.upgrade().is_none());
}
