use super::*;

#[test]
fn weight_norm_scales_each_slice_of_the_last_axis_to_g() {
    // v[2][1][2]: slices along the last axis are (3, 4) and (0, 2).
    let mut v = vec![3.0, 0.0, 4.0, 2.0];
    weight_norm_last_axis(&[10.0, 1.0], &mut v);
    assert_eq!(v, [6.0, 0.0, 8.0, 1.0]);
}

#[test]
fn the_graph_was_exported_for_the_italian_vocab() {
    let italian = crate::languages::language("it").unwrap().vocab().unwrap();
    let proto = tract_onnx::onnx()
        .proto_model_for_read(&mut &*GRAPH)
        .unwrap();
    let graph = proto.graph.unwrap();
    let head = graph
        .initializer
        .iter()
        .find(|t| t.name == "lm_head.bias")
        .unwrap();
    assert_eq!(head.dims, [italian.tokens.len() as i64]);
}
