//! Whether a device's GPU evaluation of display plans can be trusted with bodies. Some drivers
//! compile the tessellation shader and then evaluate curved faces wrongly, which showed as
//! missing walls on rounded extrusions (#17952, an Adreno 540 under Vulkan). [`tessellation_agrees`]
//! evaluates a small plan, one face on each kind of surface the shader reads (a plane, a rational
//! B-spline, a turned curve), on the device and has the kernel evaluate it too: a device whose
//! points or normals stray from the kernel's builds bodies on the CPU instead. A host opts in with
//! `solidcraft_viewport_gpu::set_tessellation_check` (the Android app does).

use cad_mesh::plan::{Curve, Surface};
use cad_mesh::{FacePlan, Mesh, TessPlan};
use cad_values::Vec3;
use solidcraft_kernel::services::tess::EvaluateMesh as _;
use solidcraft_viewport_gpu::TessGpu;

/// How far an evaluated point may be from the kernel's: the shader evaluates in f32, and the
/// plan's points lie within a few units of the origin. Normals, of unit length, get twice it.
const TOLERANCE: f64 = 1e-3;

/// Whether `gpu` evaluates the check plan as the kernel does; logs why not.
pub fn tessellation_agrees(gpu: &TessGpu) -> bool {
    let plan = plan();
    match gpu.evaluate(&plan).map_err(|e| e.to_string()).and_then(|mesh| agreement(&plan.evaluate_mesh(), &mesh)) {
        Ok(()) => true,
        Err(why) => {
            log::warn!("graphics: {} evaluates curved faces wrongly ({why}); bodies are meshed on the CPU", gpu.adapter_name());
            false
        }
    }
}

/// The plan: the plane `(1, 2, 3) + u·(2, 0, 0) + v·(0, 0.5, 0)`; a quarter of the unit circle
/// about Z as a rational quadratic along `u`, rising 2 along `v`; and the line from `(1, 0, 0)` to
/// `(1, 0, 3)` turned about Z by `v` radians. Each face is evaluated at corners, edges and inside.
fn plan() -> TessPlan {
    use std::f64::consts::{FRAC_1_SQRT_2 as R, FRAC_PI_2, PI};
    let plane = Surface::Plane { origin: Vec3::new(1.0, 2.0, 3.0), du: Vec3::new(2.0, 0.0, 0.0), dv: Vec3::new(0.0, 0.5, 0.0) };
    let quarter = Surface::Nurbs {
        degree: [2, 1],
        knots: [vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
        count: [3, 2],
        ctrl: vec![[1.0, 0.0, 0.0, 1.0], [R, R, 0.0, R], [0.0, 1.0, 0.0, 1.0], [1.0, 0.0, 2.0, 1.0], [R, R, 2.0 * R, R], [0.0, 1.0, 2.0, 1.0]],
        closed: [false, false],
    };
    let turned = Surface::Revolved {
        profile: Curve { degree: 1, knots: vec![0.0, 0.0, 1.0, 1.0], ctrl: vec![[1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 3.0, 1.0]] },
        origin: Vec3::ZERO,
        axis: Vec3::Z,
        transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        swap: false,
    };
    let at: [Vec<[f64; 2]>; 3] = [
        vec![[0.0, 0.0], [1.0, 2.0], [0.25, -1.0]],
        vec![[0.0, 0.0], [0.5, 0.0], [0.5, 0.5], [1.0, 1.0]],
        vec![[0.0, 0.0], [1.0, FRAC_PI_2], [0.5, PI], [0.0, 3.0 * FRAC_PI_2]],
    ];
    let faces = (0u32..).zip(at).map(|(face, uv)| FacePlan { face, surface: Some(face), uv, ..Default::default() }).collect();
    TessPlan { surfaces: vec![plane, quarter, turned], faces, ..Default::default() }
}

/// Whether `gpu` has the kernel's points and normals, in order.
fn agreement(kernel: &Mesh, gpu: &Mesh) -> Result<(), String> {
    if gpu.positions.len() != kernel.positions.len() || gpu.normals.len() != kernel.normals.len() {
        return Err(format!("{} points where the kernel has {}", gpu.positions.len(), kernel.positions.len()));
    }
    let apart = |a: &Vec3, b: &Vec3| solidcraft_kernel::points::point_distance([a.x, a.y, a.z], [b.x, b.y, b.z]).ok().map(|d| d.value);
    for (k, (got, want)) in gpu.positions.iter().zip(&kernel.positions).enumerate() {
        if !apart(got, want).is_some_and(|d| d <= TOLERANCE) {
            return Err(format!("point {k} at {got:?}, the kernel's at {want:?}"));
        }
    }
    for (k, (got, want)) in gpu.normals.iter().zip(&kernel.normals).enumerate() {
        if !apart(got, want).is_some_and(|d| d <= 2.0 * TOLERANCE) {
            return Err(format!("normal {k} is {got:?}, the kernel's {want:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2 as R;

    /// The kernel's evaluation of the plan has the points written out in its description, so a
    /// device that agrees with it has them too.
    #[test]
    fn the_kernel_evaluates_the_check_plan_at_its_known_points() {
        let mesh = plan().evaluate_mesh();
        let known = [
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(3.0, 3.0, 3.0),
            Vec3::new(1.5, 1.5, 3.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(R, R, 0.0),
            Vec3::new(R, R, 1.0),
            Vec3::new(0.0, 1.0, 2.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 3.0),
            Vec3::new(-1.0, 0.0, 1.5),
            Vec3::new(0.0, -1.0, 0.0),
        ];
        assert_eq!(mesh.positions.len(), known.len());
        for (got, want) in mesh.positions.iter().zip(known) {
            assert!((got.x - want.x).abs() < 1e-12 && (got.y - want.y).abs() < 1e-12 && (got.z - want.z).abs() < 1e-12, "{got:?} {want:?}");
        }
        for n in &mesh.normals {
            assert!((n.x * n.x + n.y * n.y + n.z * n.z - 1.0).abs() < 1e-12, "{n:?}");
        }
    }

    /// A device's mesh agrees when it has the kernel's points and normals within f32 rounding, and
    /// not when one point or one normal is off, or points are missing.
    #[test]
    fn a_device_that_evaluates_one_point_or_normal_wrongly_disagrees() {
        let kernel = plan().evaluate_mesh();
        let mut close = kernel.clone();
        for p in &mut close.positions {
            p.x += 1e-5;
        }
        assert_eq!(agreement(&kernel, &close), Ok(()));
        let mut moved = kernel.clone();
        moved.positions[5] = Vec3::ZERO;
        assert!(agreement(&kernel, &moved).is_err_and(|why| why.starts_with("point 5")));
        let mut turned = kernel.clone();
        turned.normals[9] = Vec3::new(0.0, 0.0, 1.0);
        assert!(agreement(&kernel, &turned).is_err_and(|why| why.starts_with("normal 9")));
        let mut short = kernel.clone();
        short.positions.pop();
        assert!(agreement(&kernel, &short).is_err());
    }
}
