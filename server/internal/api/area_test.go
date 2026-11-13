package api

import (
	"math"
	"testing"
)

func TestTheBoxAreaIsWorkedOutOnTheSphere(t *testing.T) {
	// One degree by one at the equator: 111.320 × 110.574 = 12,309.10 km² (by hand).
	if got := areaKm2(-0.5, -0.5, 0.5, 0.5); math.Abs(got-12309.10) > 0.01 {
		t.Errorf("1° at the equator: %.2f km²", got)
	}
	// At 60°N a degree of longitude is half as wide: 6,154.55 km².
	if got := areaKm2(10, 59.5, 11, 60.5); math.Abs(got-6154.55) > 1 {
		t.Errorf("1° at 60°N: %.2f km²", got)
	}
}
